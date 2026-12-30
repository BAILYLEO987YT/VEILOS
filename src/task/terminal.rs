use crate::fs::vfs::VFS;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;
use crate::security::users::{self, Action, UserRole};
use crate::security::access::Op;

// -----| path helpers |-----

/// Ensure a filesystem path starts with '/' so VFS mount-prefix
/// matching works correctly. Without this, bare filenames like
/// "HELLO.TXT" would fail to match the "/" mount.
fn normalize_path(path: &str) -> String {
    if path.starts_with('/') {
        String::from(path)
    } else {
        alloc::format!("/{}", path)
    }
}

/// The legacy low-level keyboard task is replaced by the Phase 18
/// desktop keyboard dispatcher (desktop::dispatch_key), which routes
/// input to the correct phase (login / lock / desktop) and then calls
/// apps::TERMINAL_EMU.on_key() for terminal input.
///
/// This task is kept as a no-op future so the executor slot is filled
/// and no spawn call needs to be removed from main.rs.
pub async fn terminal_task() {
    loop {
        core::future::pending::<()>().await;
    }
}

// =====================================================================
// -----| Accounts (ACCOUNTS_DESIGN.md) |-----
// =====================================================================
//
// What the account commands do once the terminal app has asked for their
// passwords with hidden input (userland/apps.rs, SecretPrompt). Each returns
// the lines to show. The prepare_* functions run first, so nobody is asked
// for a password only to be refused afterwards.

/// USERADD <name> [role], before its password is asked for: the checked
/// name and role, or why not.
pub fn account_prepare_create(name: &str, role: Option<&str>) -> Result<(String, UserRole), String> {
    let role = match role {
        None => UserRole::Standard,
        Some(r) => UserRole::parse(r).filter(|r| *r != UserRole::Root)
            .ok_or_else(|| alloc::format!("useradd: no role '{}' (admin, standard or guest)", r))?,
    };
    users::authorize(Action::CreateUser(role)).map_err(|e| alloc::format!("useradd: {}", e))?;
    let name = name.to_ascii_lowercase();
    users::validate_username(&name).map_err(|e| alloc::format!("useradd: {}", e))?;
    if users::USER_DB.lock().find(&name).is_some() {
        return Err(alloc::format!("useradd: '{}' already exists", name));
    }
    Ok((name, role))
}

/// USERADD's account, with its password (empty: none, where the role
/// allows that).
pub fn account_create(name: &str, role: UserRole, password: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Err(e) = users::authorize(Action::CreateUser(role)) {
        out.push(alloc::format!("useradd: {}", e));
        return out;
    }
    if !password.is_empty() {
        if let Err(e) = users::validate_secret(users::SecretKind::Password, password) {
            out.push(alloc::format!("useradd: {}", e));
            return out;
        }
    }
    let mut user = users::User::new(name, password, role);
    // Whoever made it knows this password: the holder picks their own at
    // their first sign-in.
    user.must_change = !password.is_empty();
    match users::USER_DB.lock().add(user) {
        Ok(()) => {
            crate::security::access::seclog(&alloc::format!("created account '{}' ({})", name, role.name()));
            out.push(alloc::format!("useradd: created '{}' ({})", name, role.name()));
            if password.is_empty() {
                out.push(String::from("useradd: no password - anyone here can sign in as it"));
            } else {
                out.push(String::from("useradd: they pick a new one at first sign-in"));
            }
        }
        Err(e) => out.push(alloc::format!("useradd: {}", e)),
    }
    out
}

/// PASSWD <name> for another account, before the new password is asked
/// for: that account's stored name, or why not.
pub fn account_prepare_reset(target: &str) -> Result<String, String> {
    users::authorize(Action::ResetPassword(target)).map_err(|e| alloc::format!("passwd: {}", e))?;
    users::USER_DB.lock().find(target).map(|u| u.username.clone())
        .ok_or_else(|| String::from("passwd: user not found"))
}

/// An admin sets another account's password.
pub fn account_reset_password(target: &str, new: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Err(e) = users::authorize(Action::ResetPassword(target)) {
        out.push(alloc::format!("passwd: {}", e));
        return out;
    }
    let mut db = users::USER_DB.lock();
    match db.find_mut(target).map(|u| u.reset_password(new)) {
        Some(Ok(outcome)) => {
            use crate::security::encryption::ResetOutcome;
            db.save();
            drop(db);
            crate::security::access::seclog(&alloc::format!("reset the password of '{}' (keys: {:?})", target, outcome));
            out.push(alloc::format!("passwd: password reset for '{}'", target));
            out.push(String::from("passwd: they pick a new one at next sign-in"));
            out.push(String::from(match outcome {
                ResetOutcome::NothingSaved => "passwd: they had no saved keys",
                ResetOutcome::Rewrapped => "passwd: their saved keys were kept (admin slot)",
                ResetOutcome::KeptForRecovery => "passwd: their keys were kept: they use KEYS RECOVER",
                ResetOutcome::Removed => "passwd: their saved keys were removed (nothing kept them)",
            }));
        }
        Some(Err(e)) => out.push(alloc::format!("passwd: {}", e)),
        None => out.push(String::from("passwd: user not found")),
    }
    out
}

/// The signed-in user changes their own password.
pub fn account_change_own_password(old: &str, new: &str) -> Vec<String> {
    let mut out = Vec::new();
    let me = users::SESSION.lock().username.clone();
    if me.is_empty() {
        out.push(String::from("passwd: nobody is signed in"));
        return out;
    }
    let mut db = users::USER_DB.lock();
    match db.find_mut(&me).map(|u| u.change_password(old, new)) {
        Some(Ok(())) => {
            if let Some(u) = db.find_mut(&me) {
                u.must_change = false;
            }
            db.save();
            drop(db);
            crate::security::access::seclog("changed their password");
            out.push(String::from("passwd: password changed"));
        }
        Some(Err(e)) => {
            // A wrong current password counts toward the back-off: keep it.
            db.save();
            out.push(alloc::format!("passwd: {}", e));
        }
        None => out.push(String::from("passwd: this account has no password to change")),
    }
    out
}

/// The signed-in user's first step again, with the sign-in back-off
/// (users::User::confirm_first_step). `wrong`: what to say for a wrong one.
/// `any_method`: a plug-in sign-in method will do too (ELEVATE); otherwise
/// only the password or PIN, which the caller uses as the key material.
fn confirm_me(me: &str, secret: &str, wrong: &str, any_method: bool) -> Result<(), String> {
    if me.is_empty() {
        return Err(String::from(wrong));
    }
    let mut db = users::USER_DB.lock();
    let r = match db.find_mut(me) {
        Some(u) if any_method => u.confirm_presence(secret),
        Some(u) => u.confirm_first_step(secret),
        None => return Err(String::from(wrong)),
    };
    db.save();
    match r {
        Ok(()) => Ok(()),
        Err(users::AuthError::Incorrect) => Err(String::from(wrong)),
        Err(e) => Err(e.message()),
    }
}

/// KEYS RELINK: the saved keys were left wrapped with an older password, so
/// sign-in couldn't open them (it keeps them instead of replacing them).
/// Wrap them with the current password.
pub fn account_relink_keys(old: &str, current: &str) -> Vec<String> {
    let mut out = Vec::new();
    let me = users::SESSION.lock().username.clone();
    if let Err(e) = confirm_me(&me, current, "that is not your current password", false) {
        out.push(alloc::format!("keys: {}", e));
        return out;
    }
    match crate::security::encryption::cen_relink(&me, old, current) {
        Ok(n) => out.push(alloc::format!("keys: re-locked; {} saved key(s) loaded", n)),
        Err(e) => out.push(alloc::format!("keys: {}", e)),
    }
    out
}

/// ELEVATE: the signed-in user's own password again; their sensitive admin
/// actions then go ahead for a while (users::elevate).
pub fn account_elevate(password: &str) -> Vec<String> {
    let mut out = Vec::new();
    let me = users::SESSION.lock().username.clone();
    match confirm_me(&me, password, "that is not your password", true) {
        Ok(()) => {
            users::elevate();
            crate::security::access::seclog("confirmed it's them (ELEVATE)");
            out.push(alloc::format!("elevate: confirmed for {} minutes", users::ELEVATION_MS / 60_000));
        }
        Err(e) => {
            crate::security::access::seclog(&alloc::format!("ELEVATE refused ({})", e));
            out.push(alloc::format!("elevate: {}", e));
        }
    }
    out
}

/// KEYS STATUS: which slots the signed-in user's saved keys have.
pub fn account_key_status() -> Vec<String> {
    let mut out = Vec::new();
    let me = users::SESSION.lock().username.clone();
    let info = crate::security::encryption::cen_slot_info(&me);
    let open = crate::security::encryption::signed_in().is_some_and(|(_, u)| u == me);
    if !info.exists {
        out.push(String::from("keys: no saved keys yet (made at your next sign-in)"));
        return out;
    }
    out.push(alloc::format!("keys: {} for this session", if open { "open" } else { "NOT open (KEYS OPEN; or RELINK, RECOVER)" }));
    out.push(alloc::format!("  sign-in slots: {}", info.sign_in));
    out.push(alloc::format!("  recovery key:  {}", if info.recovery { "yes" } else { "no  (KEYS RECOVERY ON)" }));
    out.push(alloc::format!("  admin slot:    {}", if info.system { "yes (admins can open them)" } else { "no" }));
    out
}

/// A change to the signed-in user's key slots, after their password.
#[derive(Clone, Copy, Debug)]
pub enum KeySlotChange {
    RecoveryOn,
    RecoveryOff,
    AdminSlotOn,
    AdminSlotOff,
}

/// KEYS RECOVERY ON|OFF, KEYS ADMINSLOT ON|OFF, once the user's password
/// has been asked for (hidden): someone at an unlocked desktop can't add a
/// way in.
pub fn account_key_slot(change: KeySlotChange, password: &str) -> Vec<String> {
    use crate::security::encryption as cen;
    let mut out = Vec::new();
    let me = users::SESSION.lock().username.clone();
    if let Err(e) = confirm_me(&me, password, "that is not your password", false) {
        out.push(alloc::format!("keys: {}; nothing changed", e));
        return out;
    }
    let result = match change {
        KeySlotChange::RecoveryOn => cen::cen_new_recovery_key(&me).map(|code| {
            out.push(String::from("keys: your recovery key - shown ONCE, write it down:"));
            out.push(alloc::format!("  {}", code));
            out.push(String::from("keys: forgot your password? KEYS RECOVER opens them"));
        }),
        KeySlotChange::RecoveryOff => cen::cen_remove_recovery_key(&me).map(|_| out.push(String::from("keys: recovery key removed"))),
        KeySlotChange::AdminSlotOn => cen::cen_set_system_slot(&me, true).map(|_| out.push(String::from("keys: admin slot on (a reset keeps them; admins can open them)"))),
        KeySlotChange::AdminSlotOff => cen::cen_set_system_slot(&me, false).map(|_| out.push(String::from("keys: admin slot off (a reset can't keep them)"))),
    };
    match result {
        Ok(()) => {
            crate::security::access::seclog(&alloc::format!("key slots: {:?}", change));
            let mut db = users::USER_DB.lock();
            if let Some(u) = db.find_mut(&me) {
                match change {
                    KeySlotChange::RecoveryOn => u.recovery_key = true,
                    KeySlotChange::RecoveryOff => u.recovery_key = false,
                    KeySlotChange::AdminSlotOn => u.admin_slot = true,
                    KeySlotChange::AdminSlotOff => u.admin_slot = false,
                }
            }
            db.save();
        }
        Err(e) => out.push(alloc::format!("keys: {}", e)),
    }
    out
}

/// KEYS RECOVER: open the saved keys with the recovery key, after a
/// forgotten password or an admin reset. `current`: the password now.
pub fn account_recover_keys(code: &str, current: &str) -> Vec<String> {
    use crate::security::encryption as cen;
    let mut out = Vec::new();
    let me = users::SESSION.lock().username.clone();
    if let Err(e) = confirm_me(&me, current, "that is not your current password", false) {
        out.push(alloc::format!("keys: {}", e));
        return out;
    }
    let has_secret = users::USER_DB.lock().find(&me).is_some_and(|u| u.has_secret());
    let with = if has_secret { cen::Unlock::Secret(current) } else { cen::Unlock::System };
    match cen::cen_recover(&me, code, with) {
        Ok(n) => out.push(alloc::format!("keys: recovered; {} saved key(s) loaded", n)),
        Err(cen::CenError::DecryptionFailed) => out.push(String::from("keys: that recovery key doesn't open them")),
        Err(e) => out.push(alloc::format!("keys: {}", e)),
    }
    out
}

// -----| sign-in methods (security/signin.rs) |-----

/// SIGNIN [LIST] | INSTALL <path.sys> | REMOVE <method>. ADD and DROP ask
/// for passwords, so the terminal app runs them (signin_add, signin_drop).
pub fn signin_command(args: &[&str]) -> Vec<String> {
    use crate::security::signin;
    let mut out = Vec::new();
    match args.first().map(|a| a.to_ascii_uppercase()).as_deref() {
        None | Some("LIST") => {
            let me = users::SESSION.lock().username.clone();
            let mine = users::USER_DB.lock().find(&me).map(|u| u.plugin_methods()).unwrap_or_default();
            // Fits the terminal: name, label, how it asks, +keys (opens the
            // saved keys), its driver, and whether it's on for you.
            out.push(String::from("signin: sign-in methods"));
            out.push(String::from("  name      label       asks"));
            for m in signin::list() {
                let how = match m.prompt { signin::Prompt::Text => "typed", signin::Prompt::Device => "device" };
                let keys = if m.gives_secret { " +keys" } else { "" };
                let from = m.driver.as_deref().map(|d| alloc::format!(" {}.sys", d)).unwrap_or_default();
                let on = if mine.contains(&m.name) { " ON" } else { "" };
                out.push(alloc::format!("  {:<9} {:<11} {}{}{}{}", m.name, m.label, how, keys, from, on));
            }
            for (file, names) in signin::installed() {
                let loaded = names.split(',').all(|n| n.is_empty() || signin::find(n).is_some());
                if !loaded {
                    out.push(alloc::format!("  {} not loaded: see the serial log", file));
                }
            }
            out.push(String::from("signin: SIGNIN ADD|DROP <method>: yours"));
        }
        Some("INSTALL") => match args.get(1) {
            None => out.push(String::from("Usage: SIGNIN INSTALL <path.sys>   (admins)")),
            Some(path) => {
                if let Err(e) = users::authorize(Action::ManageSignInMethods) {
                    out.push(alloc::format!("signin: {}", e));
                    return out;
                }
                let path = normalize_path(path);
                if !crate::security::access::user_may(&path, Op::Read) {
                    out.push(alloc::format!("signin: you may not read {}", path));
                    return out;
                }
                match signin::install(&path) {
                    Ok(names) => {
                        crate::security::access::seclog(&alloc::format!("installed sign-in method(s) {} from {}", names.join(", "), path));
                        out.push(alloc::format!("signin: installed {}", names.join(", ")));
                        out.push(String::from("signin: it loads at every start;"));
                        out.push(String::from("signin: each person: SIGNIN ADD <method>"));
                    }
                    Err(e) => out.push(alloc::format!("signin: {}", e)),
                }
            }
        },
        Some("REMOVE") => match args.get(1) {
            None => out.push(String::from("Usage: SIGNIN REMOVE <method>   (admins)")),
            Some(what) => {
                if let Err(e) = users::authorize(Action::ManageSignInMethods) {
                    out.push(alloc::format!("signin: {}", e));
                    return out;
                }
                match signin::remove(what) {
                    Ok((file, names)) => {
                        let using = users::USER_DB.lock().users.iter()
                            .filter(|u| u.plugin_methods().iter().any(|m| names.contains(m))).count();
                        crate::security::access::seclog(&alloc::format!("removed sign-in method(s) {} ({})", names.join(", "), file));
                        out.push(alloc::format!("signin: removed {} ({})", names.join(", "), file));
                        if using > 0 {
                            out.push(alloc::format!("signin: {} account(s) had it: back to password/PIN", using));
                        }
                    }
                    Err(e) => out.push(alloc::format!("signin: {}", e)),
                }
            }
        },
        Some("ADD") | Some("DROP") => {
            out.push(String::from("Usage: SIGNIN ADD <method>    your password, then the method (asked for, hidden)"));
            out.push(String::from("       SIGNIN DROP <method>   your password (asked for, hidden)"));
        }
        _ => out.push(String::from("Usage: SIGNIN [list] | INSTALL <path.sys> | REMOVE <method> | ADD <method> | DROP <method>")),
    }
    out
}

/// SIGNIN ADD <method>, before anything is asked: the method, how it asks,
/// its label; or why not.
pub fn signin_prepare_add(method: &str) -> Result<(String, crate::security::signin::Prompt, String), String> {
    let me = users::SESSION.lock().username.clone();
    if me.is_empty() {
        return Err(String::from("signin: nobody is signed in"));
    }
    let method = method.to_ascii_lowercase();
    let m = crate::security::signin::find(&method)
        .ok_or_else(|| alloc::format!("signin: no installed method '{}' (SIGNIN)", method))?;
    let db = users::USER_DB.lock();
    let u = db.find(&me).ok_or_else(|| String::from("signin: account not found"))?;
    if u.role == UserRole::Guest {
        return Err(String::from("signin: not for the guest account"));
    }
    if !u.steps.first().is_some_and(|s| s.methods.iter().any(|m| m.is_builtin())) {
        return Err(String::from("signin: set a password or PIN first (the backup)"));
    }
    Ok((method, m.prompt, m.label))
}

/// SIGNIN ADD: turn `method` on for the signed-in account. `input`: what
/// they'll type for it (empty for a device).
pub fn signin_add(method: &str, password: &str, input: &str) -> Vec<String> {
    use crate::security::{encryption as cen, signin};
    let mut out = Vec::new();
    let me = users::SESSION.lock().username.clone();
    if let Err(e) = confirm_me(&me, password, "that is not your password", false) {
        out.push(alloc::format!("signin: {}; nothing changed", e));
        return out;
    }
    let data = match signin::enroll(method, &me, input) {
        Ok(d) => d,
        Err(e) => {
            out.push(alloc::format!("signin: {}; nothing changed", e));
            return out;
        }
    };
    // Straight away, as at a sign-in: it has to work before it's kept.
    let Some(secret) = signin::verify(method, &me, &data, input) else {
        out.push(String::from("signin: it failed its own check; nothing changed"));
        return out;
    };
    {
        let mut db = users::USER_DB.lock();
        let r = db.find_mut(&me).ok_or_else(|| String::from("account not found")).and_then(|u| u.add_plugin_method(method, &data));
        if let Err(e) = r {
            out.push(alloc::format!("signin: {}", e));
            return out;
        }
        db.save();
    }
    crate::security::access::seclog(&alloc::format!("turned on sign-in method {}", method));
    out.push(alloc::format!("signin: {} is on (password/PIN still work)", method));
    match secret {
        Some(mut k) if cen::cen_is_open(&me) => {
            match cen::cen_add_method_slot(&me, method, &k) {
                Ok(()) => out.push(String::from("signin: it opens your saved keys too")),
                Err(e) => out.push(alloc::format!("signin: no key slot for it ({})", e)),
            }
            k.iter_mut().for_each(|b| *b = 0);
        }
        Some(_) => out.push(String::from("signin: keys closed: KEYS OPEN, then ADD again")),
        None => out.push(String::from("signin: it can't open keys: then use KEYS OPEN")),
    }
    out
}

/// SIGNIN DROP: turn `method` off for the signed-in account.
pub fn signin_drop(method: &str, password: &str) -> Vec<String> {
    let mut out = Vec::new();
    let me = users::SESSION.lock().username.clone();
    let method = method.to_ascii_lowercase();
    if let Err(e) = confirm_me(&me, password, "that is not your password", false) {
        out.push(alloc::format!("signin: {}; nothing changed", e));
        return out;
    }
    let removed = {
        let mut db = users::USER_DB.lock();
        let r = db.find_mut(&me).is_some_and(|u| u.remove_plugin_method(&method));
        db.save();
        r
    };
    if !removed {
        out.push(alloc::format!("signin: '{}' isn't on for your account", method));
        return out;
    }
    if let Err(e) = crate::security::encryption::cen_remove_method_slot(&me, &method) {
        out.push(alloc::format!("signin: its key slot wasn't removed ({})", e));
    }
    crate::security::access::seclog(&alloc::format!("turned off sign-in method {}", method));
    out.push(alloc::format!("signin: {} is off", method));
    out
}

/// KEYS OPEN: open the saved keys with the password, after signing in with
/// a method that doesn't (or when they didn't open at sign-in).
pub fn account_open_keys(password: &str) -> Vec<String> {
    use crate::security::encryption as cen;
    let mut out = Vec::new();
    let me = users::SESSION.lock().username.clone();
    if cen::cen_is_open(&me) {
        out.push(String::from("keys: already open"));
        return out;
    }
    if let Err(e) = confirm_me(&me, password, "that is not your password", false) {
        out.push(alloc::format!("keys: {}", e));
        return out;
    }
    let has_secret = users::USER_DB.lock().find(&me).is_some_and(|u| u.has_secret());
    let with = if has_secret { cen::Unlock::Secret(password) } else { cen::Unlock::System };
    match cen::cen_unlock_user(&me, with) {
        Ok(n) => out.push(alloc::format!("keys: open; {} saved key(s) loaded", n)),
        Err(cen::CenError::DecryptionFailed) => out.push(String::from("keys: your password doesn't open them: KEYS RELINK or KEYS RECOVER")),
        Err(e) => out.push(alloc::format!("keys: {}", e)),
    }
    out
}

/// The signed-in user (or, for a mesh command, nobody) may do `op` to
/// `path` (security::access); if not, say so.
fn may(path: &str, op: Op, history: &mut Vec<String>) -> bool {
    if crate::security::access::user_may(path, op) {
        return true;
    }
    if op == Op::Delete && crate::security::access::is_needed(path) {
        history.push(alloc::format!("Error: VEILOS needs '{}' where it is:", path));
        history.push(String::from("  it can't be moved, renamed or deleted"));
        return false;
    }
    let why = if op != Op::Read && crate::security::access::REMOTE.load(Ordering::Acquire) {
        " (a command from another PC can only save files in /mesh)"
    } else {
        ""
    };
    history.push(alloc::format!("Error: '{}': permission denied{}", path, why));
    false
}

/// OWNER <path>, CHOWN <path> <user|shared|system>, GRANT <path> <user> <r|rw|none>.
fn ownership_command(cmd: &str, args: &[&str]) -> Vec<String> {
    use crate::security::access::{self, Actor, Owner};
    let mut out = Vec::new();
    let me = Actor::session();
    match (cmd, args) {
        ("OWNER", [path]) => {
            let path = normalize_path(path);
            if !access::user_may(&path, Op::Read) {
                out.push(alloc::format!("owner: '{}': permission denied", path));
                return out;
            }
            let (owner, grants) = access::describe(&path);
            out.push(alloc::format!("  {}  owner: {}", path, owner));
            for (who, rw) in grants {
                out.push(alloc::format!("    shared with {} ({})", who, if rw { "read and change" } else { "read" }));
            }
        }
        ("CHOWN", [path, owner, rest @ ..]) => {
            let path = normalize_path(path);
            let new = match owner.to_ascii_lowercase().as_str() {
                "shared" => Owner::Shared,
                "system" => {
                    if !rest.first().is_some_and(|w| w.eq_ignore_ascii_case("yes")) {
                        out.push(String::from("chown: a system file can be read by everyone and changed only by admins."));
                        out.push(alloc::format!("chown: to go ahead: CHOWN {} SYSTEM YES", path));
                        return out;
                    }
                    Owner::System
                }
                name => match users::USER_DB.lock().find(name) {
                    Some(u) => Owner::User(u.uid),
                    None => {
                        out.push(alloc::format!("chown: no user '{}' (or SHARED, SYSTEM)", name));
                        return out;
                    }
                },
            };
            match access::set_owner(me, &path, new) {
                Ok(()) => out.push(alloc::format!("chown: {} now belongs to {}", path, new.describe())),
                Err(e) => out.push(alloc::format!("chown: {}", e)),
            }
        }
        ("GRANT", [path, user, how]) => {
            let path = normalize_path(path);
            let grant = match how.to_ascii_lowercase().as_str() {
                "r" | "read" => Some(false),
                "rw" | "write" => Some(true),
                "none" => None,
                _ => {
                    out.push(String::from("grant: R, RW or NONE"));
                    return out;
                }
            };
            let Some(uid) = users::USER_DB.lock().find(user).map(|u| u.uid) else {
                out.push(alloc::format!("grant: no user '{}'", user));
                return out;
            };
            match access::set_grant(me, &path, uid, grant) {
                Ok(()) => out.push(alloc::format!("grant: done ({} on {})", user, path)),
                Err(e) => out.push(alloc::format!("grant: {}", e)),
            }
        }
        ("OWNER", _) => out.push(String::from("Usage: OWNER <path>")),
        ("CHOWN", _) => out.push(String::from("Usage: CHOWN <path> <user|SHARED|SYSTEM>   (admins)")),
        _ => out.push(String::from("Usage: GRANT <path> <user> <R|RW|NONE>   (its owner or admins)")),
    }
    out
}

/// USERMOD <name> ROLE <role> | ENABLE | DISABLE | HIDE | SHOW |
/// NAME <display name> | AUTOLOGIN ON|OFF
fn usermod(args: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    out.push(match account_modify(args) {
        Ok(msg) => alloc::format!("usermod: {}", msg),
        Err(e) => alloc::format!("usermod: {}", e),
    });
    out
}

/// USERMOD's work, for the terminal and VSH (vsh/accounts_api.rs): checked
/// by users::authorize, logged. Ok: what changed.
pub fn account_modify(args: &[&str]) -> Result<String, String> {
    let usage = || String::from("Usage: USERMOD <username> ROLE <role> | ENABLE | DISABLE | HIDE | SHOW | NAME <display name> | AUTOLOGIN ON|OFF");
    let (Some(&target), Some(what)) = (args.first(), args.get(1).map(|w| w.to_ascii_uppercase())) else {
        return Err(usage());
    };
    let result: Result<String, String> = match what.as_str() {
        "ROLE" => match args.get(2).and_then(|r| UserRole::parse(r)) {
            Some(role) => users::authorize(Action::SetRole(target, role)).map_err(String::from).and_then(|_| {
                let mut db = users::USER_DB.lock();
                if role != UserRole::Guest && db.find(target).is_some_and(|u| u.steps.len() < users::POLICY.lock().min_steps_for(role)) {
                    return Err(alloc::format!("{} accounts need a password: set one first (PASSWD {})", role.name(), target));
                }
                let u = db.find_mut(target).ok_or_else(|| String::from("user not found"))?;
                u.role = role;
                let name = u.username.clone();
                db.save();
                Ok(alloc::format!("'{}' is now {}", name, role.name()))
            }),
            None => Err(String::from("ROLE needs admin, standard or guest")),
        },
        "ENABLE" | "DISABLE" => {
            let on = what == "ENABLE";
            users::authorize(Action::SetEnabled(target, on)).map_err(String::from).and_then(|_| {
                let mut db = users::USER_DB.lock();
                let u = db.find_mut(target).ok_or_else(|| String::from("user not found"))?;
                u.enabled = on;
                let name = u.username.clone();
                db.save();
                Ok(alloc::format!("'{}' is turned {}", name, if on { "on" } else { "off" }))
            })
        }
        "HIDE" | "SHOW" => {
            let hide = what == "HIDE";
            users::authorize(Action::SetHidden(target)).map_err(String::from).and_then(|_| {
                let mut db = users::USER_DB.lock();
                let u = db.find_mut(target).ok_or_else(|| String::from("user not found"))?;
                u.hidden = hide;
                let name = u.username.clone();
                db.save();
                Ok(alloc::format!("'{}' is {} on the login screen", name, if hide { "hidden" } else { "shown" }))
            })
        }
        "NAME" => {
            let display = users::clean_display_name(&args[2..].join(" "));
            if display.is_empty() {
                Err(String::from("NAME needs a display name"))
            } else {
                users::authorize(Action::SetDisplayName(target)).map_err(String::from).and_then(|_| {
                    let mut db = users::USER_DB.lock();
                    let u = db.find_mut(target).ok_or_else(|| String::from("user not found"))?;
                    u.display_name = display.clone();
                    db.save();
                    Ok(alloc::format!("display name set to \"{}\"", display))
                })
            }
        }
        "AUTOLOGIN" => match args.get(2).map(|w| w.to_ascii_uppercase()).as_deref() {
            Some(v @ ("ON" | "OFF")) => {
                let on = v == "ON";
                users::authorize(Action::SetAutoLogin(target)).map_err(String::from).and_then(|_| {
                    users::USER_DB.lock().set_auto_login(target, on)
                        .map(|_| alloc::format!("auto-login {} for '{}'", if on { "on" } else { "off" }, target))
                })
            }
            _ => Err(String::from("AUTOLOGIN needs ON or OFF")),
        },
        _ => Err(usage()),
    };
    if let Ok(msg) = &result {
        crate::security::access::seclog(&alloc::format!("usermod {}: {}", target, msg));
    }
    result
}

/// Public entry point used by the native terminal emulator app.
// DRIVER LOAD runs the driver (DriverEntry, then starting its devices) on a
// kernel thread of its own on the last CPU, not in the terminal: a vendor
// driver can take minutes, or wait forever, without giving the CPU back,
// and on the BSP that froze the desktop with it. Its result lines come
// back through DRIVER_OUTPUT, which a terminal's tick moves into its
// history (`take_driver_output`).

/// The first few samples' stack words, and for each one that points at
/// mapped kernel data (not code), where that is, how it's cached and the
/// u32 there: what a stalled driver is polling.
fn log_sampled_stack() {
    use core::sync::atomic::{AtomicU32, Ordering};
    static SHOWN: AtomicU32 = AtomicU32::new(0);
    if SHOWN.fetch_add(1, Ordering::Relaxed) >= 4 {
        return;
    }
    log_stack_words();
}

/// The words of the stack the watchdog's last sample saw.
fn log_stack_words() {
    let (rsp, words) = crate::sys::watchdog::sampled_stack();
    for (row, chunk) in words.chunks(4).enumerate() {
        let mut line = alloc::format!("[NTOS] trace: stack {:#x}:", rsp + row as u64 * 32);
        for w in chunk {
            line.push_str(&alloc::format!(" {:016x}", w));
        }
        crate::serial_println!("{}", line);
    }
    let mut seen: Vec<u64> = Vec::new();
    for (i, &w) in words.iter().enumerate() {
        if w < 0xFFFF_8000_0000_0000 || w & 3 != 0 || seen.contains(&w) || crate::nt::ntos::seh::in_driver(w) {
            continue;
        }
        seen.push(w);
        let Some((pa, flags)) = crate::mm::memory::translate_with_flags(w) else { continue };
        // Not device memory (the PC hole below 4 GiB): a register read can
        // have side effects.
        let device = (0xA000_0000..0x1_0000_0000).contains(&pa);
        let v = if device { 0xFFFF_FFFF } else { unsafe { core::ptr::read_volatile(w as *const u32) } };
        // Entry bits: PWT 3, PCD 4, and 7 (PAT in a 4 KiB entry, the size
        // in a larger one).
        crate::serial_println!(
            "[NTOS] trace: stack word {} -> {:#x}: physical {:#x}, entry flags {:#x}, u32 {}",
            i, w, pa, flags.bits() & 0xFFF, if device { alloc::string::String::from("(device, not read)") } else { alloc::format!("{:#010x}", v) }
        );
    }
}

/// Where DRIVER LOAD leaves the kernel log when it's done.
const DRIVER_LOAD_LOG: &str = "/var/log/driver-load.log";

/// The kernel log to the system volume (and flushed), by itself: a display
/// driver can take the screen away (the PC went black), and DMESG SAVE then
/// means typing blind. Its line for the terminal.
fn save_driver_log() -> String {
    crate::nt::dxgk::log_interrupt_counts();
    crate::nt::ntos::ke::log_long_waits(5_000);
    // The display driver's memory objects, at the second and fourth saves
    // (30 s and 60 s in): what it gave its GPU to read and write.
    let unloading = DRIVER_UNLOADING.load(core::sync::atomic::Ordering::Acquire);
    if unloading {
        // No GPU register reads while a driver stops (dxgk::QUIET): it may
        // be powering the GPU down. Where the desktop's CPU is instead,
        // and the driver's last calls.
        static SHOWN: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        crate::serial_println!("[NTOS] trace: save at {} ms", crate::arch::time::now_ms());
        log_cpu_sample(0, "the desktop's");
        if SHOWN.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 2 {
            crate::nt::ntos::calltrace::dump("DRIVER UNLOAD so far", 40);
        }
    }
    if DRIVER_LOADING.load(core::sync::atomic::Ordering::Acquire) && crate::nt::ntos::tracing() && !unloading {
        static SAVES: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        let n = SAVES.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        if n == 1 || n == 3 {
            let path = if n == 1 { "/var/log/pmo1.bin" } else { "/var/log/pmo2.bin" };
            let snap = crate::nt::dxgk::pmo::snapshot(32 << 20);
            match crate::fs::vfs::VFS.write_file(path, &snap) {
                Ok(()) => crate::serial_println!("[NTOS] trace: the memory objects' pages ({} bytes) are saved in {}", snap.len(), path),
                Err(e) => crate::serial_println!("[NTOS] trace: {} not saved: {:?}", path, e),
            }
        }
    }
    // Where the load's own thread is (the PC's start-up stalled outside
    // any wait VEILOS saw).
    if DRIVER_LOADING.load(core::sync::atomic::Ordering::Acquire) && crate::nt::ntos::tracing() {
        let cpu = load_cpu();
        match crate::sys::watchdog::sample_cpu(cpu) {
            Some((rip, irql, flags, frames)) => {
                let mut line = alloc::format!("[NTOS] trace: the driver-load CPU {} is at ", cpu);
                let _ = crate::nt::ntos::seh::write_address(&mut line, rip);
                line.push_str(&alloc::format!(", IRQL {}, interrupts {}; on its stack:", irql, if flags & (1 << 9) != 0 { "on" } else { "off" }));
                for f in frames {
                    line.push(' ');
                    let _ = crate::nt::ntos::seh::write_address(&mut line, f);
                }
                crate::serial_println!("{}", line);
                if unloading {
                    log_stack_words();
                } else {
                    log_sampled_stack();
                }
            }
            None => crate::serial_println!("[NTOS] trace: the driver-load CPU {} didn't answer a sample", cpu),
        }
    }
    let text = crate::sys::klog::text();
    match crate::fs::vfs::VFS.write_file(DRIVER_LOAD_LOG, text.as_bytes()) {
        Ok(()) => {
            crate::fs::block::flush_all();
            crate::serial_println!("[NTOS] the kernel log ({} bytes) is saved in {}", text.len(), DRIVER_LOAD_LOG);
            alloc::format!("  the kernel log is saved in {}", DRIVER_LOAD_LOG)
        }
        Err(e) => alloc::format!("  {} not saved: {:?}", DRIVER_LOAD_LOG, e),
    }
}

/// One line: where CPU `cpu` is, by the watchdog's sample.
fn log_cpu_sample(cpu: usize, whose: &str) {
    match crate::sys::watchdog::sample_cpu(cpu) {
        Some((rip, irql, flags, frames)) => {
            let mut line = alloc::format!("[NTOS] trace: {} CPU {} is at ", whose, cpu);
            let _ = crate::nt::ntos::seh::write_address(&mut line, rip);
            line.push_str(&alloc::format!(", IRQL {}, interrupts {}; on its stack:", irql, if flags & (1 << 9) != 0 { "on" } else { "off" }));
            for f in frames {
                line.push(' ');
                let _ = crate::nt::ntos::seh::write_address(&mut line, f);
            }
            crate::serial_println!("{}", line);
        }
        None => crate::serial_println!("[NTOS] trace: {} CPU {} didn't answer a sample", whose, cpu),
    }
}

/// The kernel log to the driver-load log now, from the load's own thread:
/// a step that may hang the desktop's CPU (and so its 15 s saves) leaves
/// what came before it on disk.
pub fn save_kernel_log_now(why: &str) {
    crate::serial_println!("[NTOS] the kernel log is saved {}", why);
    let text = crate::sys::klog::text();
    match crate::fs::vfs::VFS.write_file(DRIVER_LOAD_LOG, text.as_bytes()) {
        Ok(()) => {
            crate::fs::block::flush_all();
        }
        Err(e) => crate::serial_println!("[NTOS] {} not saved: {:?}", DRIVER_LOAD_LOG, e),
    }
}

/// A DRIVER UNLOAD is running (traced, its saves sampling its CPU).
static DRIVER_UNLOADING: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// A DRIVER LOAD or UNLOAD is running: another one waits for it.
static DRIVER_LOADING: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Run a DRIVER LOAD or UNLOAD on a kernel thread of its own on the driver
/// CPU, the desktop staying usable; its lines come back through
/// DRIVER_OUTPUT. While it runs the log is saved every 15 s too: a driver
/// can take minutes, or never finish, with the screen black (the desktop's
/// CPU still saves it). The returned line is for the terminal now.
fn driver_job(verb: &str, what: String, thread: &'static str, job: impl FnOnce() -> Vec<String> + Send + 'static) -> String {
    let cpu = load_cpu();
    DRIVER_LOADING.store(true, core::sync::atomic::Ordering::Release);
    crate::serial_println!("[NTOS] {} {} on CPU {}", verb, what, cpu);
    // The saves run on a CPU of their own, neither the desktop's nor the
    // driver's: a step that stalls either still leaves its log on disk.
    let saver = if cpu > 1 { cpu - 1 } else { cpu };
    crate::sched::kthread::spawn_on(saver, "driver log saves", || {
        loop {
            let quarter = -150_000_000i64; // 15 s, in 100 ns units
            let _ = crate::nt::ntos::ke::wait_for(|| !DRIVER_LOADING.load(core::sync::atomic::Ordering::Acquire), &quarter);
            if !DRIVER_LOADING.load(core::sync::atomic::Ordering::Acquire) {
                break;
            }
            save_driver_log();
        }
        crate::sched::kthread::exit_current()
    });
    crate::sched::kthread::spawn_on(cpu, thread, move || {
        let mut out = job();
        DRIVER_LOADING.store(false, core::sync::atomic::Ordering::Release);
        out.push(save_driver_log());
        x86_64::instructions::interrupts::without_interrupts(|| DRIVER_OUTPUT.lock().extend(out));
        crate::sched::kthread::exit_current()
    });
    alloc::format!("  {} {} on CPU {}: the desktop stays usable; the result comes here", verb, what, cpu)
}
/// Its result lines, not yet shown.
static DRIVER_OUTPUT: spin::Mutex<Vec<String>> = spin::Mutex::new(Vec::new());

/// The CPU a driver loads on: the last one online (the BSP when it's the
/// only one; the thread then runs whenever the driver waits).
fn load_cpu() -> usize {
    let online = crate::arch::smp::CPU_ONLINE.load(core::sync::atomic::Ordering::Acquire);
    (63 - online.leading_zeros()) as usize
}

/// From a terminal's tick: DRIVER LOAD's result lines, once it's done.
pub fn take_driver_output() -> Vec<String> {
    x86_64::instructions::interrupts::without_interrupts(|| match DRIVER_OUTPUT.try_lock() {
        Some(mut o) if !o.is_empty() => core::mem::take(&mut *o),
        _ => Vec::new(),
    })
}

/// Lines from work a command left going in the background (ZIP, UNZIP):
/// shown like DRIVER LOAD's.
pub fn show_later(lines: Vec<String>) {
    x86_64::instructions::interrupts::without_interrupts(|| DRIVER_OUTPUT.lock().extend(lines));
}

pub fn execute_command_pub(cmd: &str, history: &mut Vec<String>) {
    execute_command(cmd, history);
}

/// Commands that act with the signed-in user's account rights. Another
/// machine on the mesh must not run them: it would act as whoever is signed
/// in here, an admin included.
const LOCAL_ONLY: &[&str] = &[
    "USERADD", "USERDEL", "USERMOD", "USERS", "PASSWD", "UNLOCK", "GUEST", "LOGOUT", "MODE", "KEYS", "VAULT",
    "PKG", "CHOWN", "GRANT", "ELEVATE", "SIGNIN", "FIREWALL",
    // Admin tasks: with an admin signed in, a peer would run these as them.
    "DRIVER", "INSTALL", "UPDATE", "BROWSER", "CRASH", "WIFI", "VOLUME", "RECOVERY",
    // A paired node is trusted by this one, not by the others it is paired with.
    "EXEC", "DFSGET", "DFSPUT",
    // These go on after the command, and report to a terminal here.
    "ZIP", "UNZIP",
];

/// A command sent by another machine on the mesh (net/distributed.rs exec
/// requests and task capsules, sched/scheduler.rs capsules). Account,
/// sign-in, mode and key commands are refused; everything else runs as
/// before.
pub fn execute_remote_command(cmd: &str, history: &mut Vec<String>) {
    let name = cmd.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
    if LOCAL_ONLY.contains(&name.as_str()) {
        crate::serial_println!("[TERM] {} refused: sent from another machine", name);
        history.push(alloc::format!("{}: not allowed from another machine", name));
        return;
    }
    // File checks act as nobody (shared and system files only), not as
    // whoever is signed in here.
    crate::security::access::REMOTE.store(true, Ordering::Release);
    execute_command(cmd, history);
    crate::security::access::REMOTE.store(false, Ordering::Release);
}

/// Every command word execute_command knows, for Tab completion in the
/// terminal (userland::apps). Keep it in step with the match below.
pub const COMMANDS: &[&str] = &[
    "HELP", "LS", "CAT", "HEAD", "PWD", "MKDIR", "RM", "PS", "KILL", "CAPS", "POLICY", "PKG",
    "TRACE", "PROFILE", "DBG", "SDK", "FUZZ", "AUDIT", "STRESS", "UPDATE", "BROWSER", "DOCS", "VSH",
    "CLEAR", "GFXTEST", "FONTS", "WHOAMI", "LOGOUT", "USERADD", "PASSWD", "USERDEL", "UNLOCK",
    "USERMOD", "ELEVATE", "CP", "OWNER", "CHOWN", "GRANT", "SIGNIN", "GUEST", "USERS", "ECHO", "DATE",
    "UPTIME", "TZ", "KEYBOARD", "WORKERS", "KEYS", "VAULT", "SOUND", "RUN", "SLOTS", "IOMMU", "DISPLAYS", "GPUTEST",
    "INSTALL", "DRIVER", "USB", "DEVICES", "FREE", "COUNTERS", "NET", "PEERS", "DIAG", "PING", "EXEC",
    "DFSGET", "DFSPUT", "MODE", "WIFI", "DMESG", "REBOOT", "RESTART", "BATTERY", "TEMPS", "BRIGHTNESS", "CRASH", "SYSPROF",
    "SAMPLE", "OPEN", "THREADS", "BROKER", "CHECKPOINT", "MESH_OFFLOAD_APPROVE",
    "MESH_OFFLOAD_DENY", "OFFLOAD", "CAPSULE", "SHELL", "APPLOG", "APPUI", "MESH", "FIREWALL", "ZIP", "UNZIP", "VOLUME", "RECOVERY",
];

/// MESH: this node's identity, pairing, and the paired list
/// (net/mesh_trust.rs, net/mesh_pair.rs).
/// HW: the CPUs as native apps see them (NATIVE_ABI_DESIGN.md §9): kind
/// (performance or efficiency core), SMT and cache siblings. HW APPS: where
/// each placed app runs, and the user's APP_PLACEMENT. HW CORES: each
/// CPU's threads and which CPUs are reserved (perf.cores). HW SIMULATE <cpus> |
/// OFF (admins): treat those CPUs as efficiency cores and the rest as
/// performance cores, to try placement on a CPU without hybrid cores.
/// MODE: the system's mode and every program's (native/mode.rs).
fn mode_status(history: &mut Vec<String>) {
    use crate::security::policy::{self, mode_name};
    history.push(alloc::format!("  The system is in {} Mode.", mode_name(policy::system())));
    for (pid, name, m, held, switching) in crate::native::mode::programs() {
        let how = if switching { "switching" } else if held { "held" } else { "follows the system" };
        let (through, back) = crate::fs::block::writes_of(pid);
        let disk = if through + back == 0 {
            String::new()
        } else {
            alloc::format!("  disk: {} KiB written through, {} KiB cached", through / 2, back / 2)
        };
        history.push(alloc::format!("  {:>5}  {:<28} {:<12} {}{}", pid, name, mode_name(m), how, disk));
    }
    if let Some(p) = crate::native::mode::popup() {
        history.push(alloc::format!("  Waiting for a choice after the switch to {} Mode ({} program(s)): MODE APP pid ..., or MODE DONE.", mode_name(p.to), p.rows.len()));
    }
    history.push(String::from("  Usage: MODE [SECURITY|PERFORMANCE]  MODE APP pid SECURITY|PERFORMANCE|FOLLOW  MODE DONE"));
}

/// MODE APP pid SECURITY|PERFORMANCE|FOLLOW: one program in its own mode,
/// or back to following the system.
fn mode_app_command(parts: &[&str], history: &mut Vec<String>) {
    use crate::security::policy::PolicyMode;
    let pid = parts.get(2).and_then(|p| p.parse::<u32>().ok());
    let target = match parts.get(3).copied() {
        Some("SECURITY") => Some(Some(PolicyMode::Security)),
        Some("PERFORMANCE") => Some(Some(PolicyMode::Performance)),
        Some("FOLLOW") => Some(None),
        _ => None,
    };
    let (Some(pid), Some(target)) = (pid, target) else {
        history.push(String::from("  Usage: MODE APP pid SECURITY|PERFORMANCE|FOLLOW"));
        return;
    };
    // Into Performance Mode (held there, or following a system in it)
    // relaxes its checks: the right to enter Performance Mode.
    if target.unwrap_or_else(crate::security::policy::system) == PolicyMode::Performance {
        if let Err(e) = crate::security::users::authorize(crate::security::users::Action::EnterPerformanceMode) {
            history.push(alloc::format!("  mode: {}", e));
            return;
        }
    }
    match crate::native::mode::set_program(pid, target) {
        Ok(msg) => {
            crate::security::access::seclog(&alloc::format!("MODE APP {}: {}", pid, msg));
            history.push(alloc::format!("  {}", msg));
        }
        Err(e) => history.push(alloc::format!("  mode: {}", e)),
    }
}

/// FIREWALL: the user's rules for programs' connections in Security Mode
/// (net/network.rs). Changing them is an admin task.
fn firewall_command(parts: &[&str], typed: &[&str], history: &mut Vec<String>) {
    use crate::net::network::{self, FirewallRule};
    match parts.get(1).copied() {
        None | Some("LIST") => {
            let rules = network::user_rules();
            history.push(String::from("  In Security Mode, programs may connect out and may not listen on the network unless a rule says otherwise."));
            history.push(String::from("  Programs in Performance Mode aren't checked. Later rules win."));
            if rules.is_empty() {
                history.push(String::from("  No rules (/etc/firewall.txt)."));
            }
            for (i, r) in rules.iter().enumerate() {
                history.push(alloc::format!("  {:>3}  {}", i + 1, r.to_line()));
            }
        }
        Some("ALLOW") | Some("DENY") => {
            if let Err(e) = crate::security::users::authorize(crate::security::users::Action::AdminTask) {
                history.push(alloc::format!("  firewall: {}", e));
                return;
            }
            let line = typed[1..].join(" ").to_ascii_lowercase();
            match FirewallRule::parse_line(&line) {
                Ok(r) => {
                    let text = r.to_line();
                    let mut rules = network::user_rules();
                    rules.push(r);
                    match network::set_user_rules(rules) {
                        Ok(()) => history.push(alloc::format!("  Added: {}", text)),
                        Err(e) => history.push(alloc::format!("  Added (in force, but {}): {}", e, text)),
                    }
                    crate::security::access::seclog(&alloc::format!("firewall rule added: {}", text));
                }
                Err(e) => history.push(alloc::format!("  firewall: {}", e)),
            }
        }
        Some("REMOVE") => {
            if let Err(e) = crate::security::users::authorize(crate::security::users::Action::AdminTask) {
                history.push(alloc::format!("  firewall: {}", e));
                return;
            }
            let mut rules = network::user_rules();
            let Some(n) = parts.get(2).and_then(|n| n.parse::<usize>().ok()).filter(|&n| n >= 1 && n <= rules.len()) else {
                history.push(String::from("  Usage: FIREWALL REMOVE n (the rule's number in FIREWALL)"));
                return;
            };
            let gone = rules.remove(n - 1).to_line();
            match network::set_user_rules(rules) {
                Ok(()) => history.push(alloc::format!("  Removed: {}", gone)),
                Err(e) => history.push(alloc::format!("  Removed (in force, but {}): {}", e, gone)),
            }
            crate::security::access::seclog(&alloc::format!("firewall rule removed: {}", gone));
        }
        _ => history.push(String::from("  Usage: FIREWALL  FIREWALL ALLOW|DENY IN|OUT|BOTH TCP|UDP|ANY port|ANY [program.exe]  FIREWALL REMOVE n")),
    }
}

fn hw_command(parts: &[&str], typed: &[&str], history: &mut Vec<String>) {
    use crate::arch::cpuinfo;
    match parts.get(1).copied() {
        None => {
            let v = cpuinfo::vendor();
            let b = cpuinfo::brand();
            let name = core::str::from_utf8(&b).unwrap_or("").trim_end_matches('\0');
            let (family, model, stepping) = cpuinfo::signature();
            let (base, max) = cpuinfo::mhz();
            history.push(alloc::format!("  {} ({}), family {:#x} model {:#x} stepping {}, base {} MHz, max {} MHz",
                name, core::str::from_utf8(&v).unwrap_or("?"), family, model, stepping, base, max));
            let (p, e) = cpuinfo::kinds();
            history.push(if p | e == 0 {
                String::from("  Every core is the same kind (no performance and efficiency cores).")
            } else {
                alloc::format!("  Performance cores: CPUs {}; efficiency cores: CPUs {}{}", cpuinfo::format_cpus(p), cpuinfo::format_cpus(e),
                    if cpuinfo::simulated() { " (SIMULATED by HW SIMULATE)" } else { "" })
            });
            for c in cpuinfo::cpus().into_iter().flatten() {
                history.push(alloc::format!(
                    "  CPU {}: {}, package {} core {} thread {}, SMT {}, L2 {} KiB with {}, L3 {} KiB with {}",
                    c.cpu, cpuinfo::kind_name(c.kind), c.package, c.core, c.thread,
                    cpuinfo::format_cpus(c.smt_siblings), c.l2_kib, cpuinfo::format_cpus(c.l2_siblings),
                    c.l3_kib, cpuinfo::format_cpus(c.l3_siblings)));
            }
            if let Some(c) = cpuinfo::cpus().into_iter().flatten().next() {
                let names: Vec<&str> = veil_abi::cpu_feature::NAMES.iter().filter(|(b, _)| c.features & b != 0).map(|(_, n)| *n).collect();
                history.extend(wrap_lines(&alloc::format!("  Features (CPU 0): {}", names.join(" "))));
            }
        }
        Some("APPS") => {
            let pm = crate::sched::process::PROCESSOR.lock();
            let mut any = false;
            for p in pm.processes.iter().filter(|p| p.is_alive()) {
                let set = p.placed_cpus.load(Ordering::Acquire);
                if set != 0 {
                    history.push(alloc::format!("  pid {} {}: CPUs {}", p.pid, p.name, cpuinfo::format_cpus(set)));
                    any = true;
                }
            }
            drop(pm);
            if !any {
                history.push(String::from("  No running app has a placement (they run on every CPU)."));
            }
            let rules = crate::native::hw::rules_text();
            if rules.is_empty() {
                history.push(String::from("  APP_PLACEMENT: none (set it in your user.vsh)"));
            } else {
                history.push(String::from("  APP_PLACEMENT:"));
                for r in rules {
                    history.push(alloc::format!("    {}", r));
                }
            }
        }
        Some("CORES") => {
            // Every CPU's threads, and which are reserved (perf.cores). Also
            // on the serial line, for checking a reservation from outside.
            let names: Vec<(u32, String)> = {
                let pm = crate::sched::process::PROCESSOR.lock();
                pm.processes.iter().map(|p| (p.pid, p.name.clone())).collect()
            };
            let name_of = |pid: u32| names.iter().find(|(p, _)| *p == pid).map_or("?", |(_, n)| n.as_str());
            let online = crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire);
            for cpu in (0..crate::arch::smp::MAX_CPUS).filter(|c| online & (1u64 << c) != 0) {
                let by = crate::arch::smp::reserved_by(cpu);
                let head = if by != 0 {
                    alloc::format!("CPU {}: reserved for pid {} ({})", cpu, by, name_of(by))
                } else {
                    alloc::format!("CPU {}:", cpu)
                };
                let mut line = String::new();
                for t in crate::sched::kthread::threads_on(cpu) {
                    let who = if t.boot {
                        String::from(if cpu == 0 { "boot" } else { "park" })
                    } else if t.pid == 0 {
                        alloc::format!("{} (kernel)", t.name)
                    } else {
                        alloc::format!("{} (pid {} {})", t.name, t.pid, name_of(t.pid))
                    };
                    line.push_str(&alloc::format!(" [{} {} {}]", t.id, who, t.state));
                }
                crate::serial_println!("[HW] CORES {}{}", head, line);
                history.extend(wrap_lines(&alloc::format!("  {}{}", head, line)));
            }
        }
        Some("SIMULATE") => {
            if let Err(e) = users::authorize(Action::AdminTask) {
                history.push(alloc::format!("HW SIMULATE: {}", e));
                return;
            }
            match typed.get(2).copied() {
                Some(w) if w.eq_ignore_ascii_case("OFF") => {
                    cpuinfo::simulate(None);
                    crate::serial_println!("[HW] simulated core kinds off");
                    history.push(String::from("  Core kinds are the CPU's own again."));
                }
                Some(w) => match cpuinfo::parse_cpus(w) {
                    Some(m) => {
                        cpuinfo::simulate(Some(m));
                        crate::serial_println!("[HW] SIMULATED: efficiency cores {}, performance cores the rest", cpuinfo::format_cpus(m));
                        history.push(alloc::format!("  SIMULATED: CPUs {} count as efficiency cores, the rest as performance cores,", cpuinfo::format_cpus(m)));
                        history.push(String::from("  for apps placed from now on (HW SIMULATE OFF to stop). The hardware is unchanged."));
                    }
                    None => history.push(String::from("  HW SIMULATE: give CPUs like 2-3 or 1,3, or OFF")),
                },
                None => history.push(String::from("Usage: HW SIMULATE <cpus>|OFF")),
            }
        }
        _ => history.push(String::from("Usage: HW | HW APPS | HW CORES | HW SIMULATE <cpus>|OFF")),
    }
}

fn mesh_command(parts: &[&str], typed: &[&str], history: &mut Vec<String>) {
    use crate::net::{mesh_pair, mesh_trust};
    let sub = parts.get(1).copied().unwrap_or("STATUS");
    match sub {
        "STATUS" => {
            match mesh_trust::identity() {
                Ok(id) => history.push(alloc::format!("  This node: {}", id.fingerprint())),
                Err(e) => history.push(alloc::format!("  This node has no identity: {}", e)),
            }
            history.push(alloc::format!("  Paired with {} node(s) (MESH PAIRED to list them).", mesh_trust::paired_list().len()));
            match mesh_pair::view() {
                None => history.push(String::from("  No pairing under way.")),
                Some(v) => mesh_pair_view(&v, history),
            }
        }
        "PAIR" => match parts.get(2).copied() {
            None | Some("STATUS") => match mesh_pair::view() {
                None => history.push(String::from("  No pairing under way. Usage: MESH PAIR [peerN|ip]")),
                Some(v) => mesh_pair_view(&v, history),
            },
            Some("CONFIRM") | Some("YES") => match mesh_pair::confirm() {
                Ok(()) => history.push(String::from("  Confirmed here. The other machine must confirm too.")),
                Err(e) => history.push(alloc::format!("Error: {}", e)),
            },
            Some("CANCEL") | Some("NO") => {
                mesh_pair::reject();
                history.push(String::from("  Pairing cancelled."));
            }
            Some(target) => {
                let node = {
                    let mesh = crate::net::distributed::NODE_MESH.lock();
                    mesh.resolve_target(target).and_then(|id| mesh.peers.get(&id).map(|p| (p.ip, p.identity.map(|k| k.dh))))
                };
                let key = node.and_then(|n| n.1);
                let ip = node.map(|n| n.0).or_else(|| {
                    let o: Vec<u8> = target.split('.').filter_map(|x| x.parse().ok()).collect();
                    (o.len() == 4).then(|| smoltcp::wire::Ipv4Address::new(o[0], o[1], o[2], o[3]))
                });
                let Some(ip) = ip else {
                    history.push(String::from("Error: unknown node (a peerN alias or id from PEERS, or an IP address)"));
                    return;
                };
                match mesh_pair::start(ip, key) {
                    Ok(()) => {
                        history.push(alloc::format!("  Pairing with {}... Both machines will show a code.", ip));
                        history.push(String::from("  If the codes match, confirm on both (the dialog, or MESH PAIR CONFIRM)."));
                    }
                    Err(e) => history.push(alloc::format!("Error: {}", e)),
                }
            }
        },
        "PAIRED" => {
            let list = mesh_trust::paired_list();
            if list.is_empty() {
                history.push(String::from("  No paired nodes."));
            }
            for p in list {
                let id: String = p.node.iter().map(|b| alloc::format!("{:02x}", b)).collect();
                history.push(alloc::format!("  {}  {}  (id {} when paired)", p.id.fingerprint(), p.name, id));
            }
        }
        "UNPAIR" => {
            if let Err(e) = mesh_pair::may_manage() {
                history.push(alloc::format!("Error: {}", e));
                return;
            }
            let Some(fp) = typed.get(2) else {
                history.push(String::from("Usage: MESH UNPAIR [fingerprint] (see MESH PAIRED; the first 4+ characters will do)"));
                return;
            };
            match mesh_trust::remove_paired(fp) {
                Ok(p) => {
                    crate::security::access::seclog(&alloc::format!("mesh: unpaired {} ({})", p.name, p.id.fingerprint()));
                    history.push(alloc::format!("  Unpaired {} ({}). It can no longer connect to this node.", p.name, p.id.fingerprint()));
                }
                Err(e) => history.push(alloc::format!("Error: {}", e)),
            }
        }
        "RESET" => {
            if let Err(e) = mesh_pair::may_manage() {
                history.push(alloc::format!("Error: {}", e));
                return;
            }
            match mesh_trust::reset() {
                Ok(id) => {
                    crate::security::access::seclog(&alloc::format!("mesh: new identity {}, pairings forgotten", id.fingerprint()));
                    history.push(alloc::format!("  New identity: {}. Pair again with your other PCs.", id.fingerprint()));
                }
                Err(e) => history.push(alloc::format!("Error: {}", e)),
            }
        }
        "SYNC" => match parts.get(2).copied() {
            None | Some("STATUS") => {
                for line in crate::net::mesh_sync::status_lines() {
                    history.push(line);
                }
            }
            Some(w @ ("ON" | "OFF")) => {
                if let Err(e) = mesh_pair::may_manage() {
                    history.push(alloc::format!("Error: {}", e));
                    return;
                }
                crate::net::mesh_sync::set_on(w == "ON");
                crate::security::access::seclog(&alloc::format!("mesh: sync turned {}", w.to_ascii_lowercase()));
                history.push(alloc::format!("  Sync of /mesh is {}.", w.to_ascii_lowercase()));
            }
            Some(_) => history.push(String::from("Usage: MESH SYNC [ON|OFF]")),
        },
        "JOBS" => {
            for line in crate::net::mesh_kernel::status_lines() {
                history.push(line);
            }
        }
        // The mesh manager's role buttons, for this node's own role.
        "ROLE" => {
            use crate::net::distributed::{NodeType, NODE_MESH};
            let role = match parts.get(2).copied() {
                None => {
                    let mesh = NODE_MESH.lock();
                    let takes = mesh.local_caps & crate::net::distributed::CAP_EXEC != 0;
                    history.push(alloc::format!("  This PC is {:?}: it {} work from other PCs.", mesh.local_type, if takes { "takes" } else { "doesn't take" }));
                    return;
                }
                Some("COMPUTE") => NodeType::Compute,
                Some("STORAGE") => NodeType::Storage,
                Some("DELEGATE") => NodeType::Delegate,
                Some("TENANT") => NodeType::Tenant,
                Some("HUB") => NodeType::Hub,
                Some("CONTROLLER") => NodeType::Controller,
                Some(_) => {
                    history.push(String::from("Usage: MESH ROLE [COMPUTE|STORAGE|DELEGATE|TENANT|HUB|CONTROLLER] [peerN|name] (no node: this PC)"));
                    return;
                }
            };
            if let Err(e) = mesh_pair::may_manage() {
                history.push(alloc::format!("Error: {}", e));
                return;
            }
            let mut mesh = NODE_MESH.lock();
            let target = match parts.get(3) {
                None => None,
                Some(t) => match mesh.resolve_target(t) {
                    Some(id) => Some(id),
                    None => {
                        history.push(String::from("Error: unknown node (a peerN alias, name or id from PEERS)"));
                        return;
                    }
                },
            };
            let r = mesh.change_role(target, role);
            drop(mesh);
            history.push(match r {
                Ok(m) => alloc::format!("  {}", m),
                Err(e) => alloc::format!("Error: {}", e),
            });
        }
        // Which Hub a PC is under (the Mesh Manager's map).
        "LINK" => {
            use crate::net::distributed::{NodeId, NODE_MESH};
            let Some(to) = typed.get(2) else {
                history.push(match crate::net::mesh_links::under() {
                    None => String::from("  This PC is linked to the Controller."),
                    Some(h) => {
                        let mesh = NODE_MESH.lock();
                        alloc::format!("  This PC is linked to {}.", mesh.peers.get(&h).map(|p| p.hostname.clone()).unwrap_or_else(|| h.to_hex()))
                    }
                });
                return;
            };
            if let Err(e) = mesh_pair::may_manage() {
                history.push(alloc::format!("Error: {}", e));
                return;
            }
            let find = |s: &str| -> Result<NodeId, String> {
                let mesh = NODE_MESH.lock();
                if s.eq_ignore_ascii_case(&mesh.hostname) {
                    return Ok(mesh.local_id);
                }
                mesh.resolve_target(s).ok_or_else(|| String::from("unknown node (a peerN alias, name or id from PEERS)"))
            };
            let r = (|| {
                let hub = if to.eq_ignore_ascii_case("CONTROLLER") { None } else { Some(find(to)?) };
                let target = typed.get(3).map(|t| find(t)).transpose()?;
                crate::net::mesh_links::link(target, hub)
            })();
            history.push(match r {
                Ok(m) => alloc::format!("  {}", m),
                Err(e) => alloc::format!("Error: {}", e),
            });
        }
        "SHARE" => {
            use crate::sched::scheduler::OffloadPolicy;
            let p = match parts.get(2).copied() {
                None => {
                    for line in crate::net::mesh_kernel::status_lines() {
                        history.push(line);
                    }
                    return;
                }
                Some("ASK") => OffloadPolicy::Ask,
                Some("ALL") => OffloadPolicy::Always,
                Some("OFF") => OffloadPolicy::Disabled,
                Some(_) => {
                    history.push(String::from("Usage: MESH SHARE [ASK|ALL|OFF]"));
                    return;
                }
            };
            if let Err(e) = mesh_pair::may_manage() {
                history.push(alloc::format!("Error: {}", e));
                return;
            }
            history.push(alloc::format!("  {}", set_mesh_share(p)));
        }
        "GAIN" => {
            let Some(v) = parts.get(2) else {
                history.push(match crate::net::mesh_config::gain() {
                    0 => String::from("  Any gain: work is shared whenever that is faster at all."),
                    g => alloc::format!("  A node is given work only if that makes the job {}% faster.", g),
                });
                return;
            };
            let g = if *v == "ANY" { Some(0) } else { v.trim_end_matches('%').parse::<u32>().ok().filter(|g| *g <= crate::net::mesh_config::GAIN_MAX) };
            let Some(g) = g else {
                history.push(String::from("Usage: MESH GAIN [ANY|per cent] (work this PC gives or takes has to make a job this much faster)"));
                return;
            };
            if let Err(e) = mesh_pair::may_manage() {
                history.push(alloc::format!("Error: {}", e));
                return;
            }
            history.push(alloc::format!("  {}", set_mesh_gain(g)));
        }
        "SLEEP" => {
            let Some(v) = parts.get(2) else {
                history.extend(crate::net::mesh_sleep::status_lines());
                return;
            };
            let m = if *v == "OFF" { Some(0) } else { v.parse::<u32>().ok().filter(|m| (1..=crate::net::mesh_config::SLEEP_MAX).contains(m)) };
            let Some(m) = m else {
                history.push(String::from("Usage: MESH SLEEP [OFF|minutes] (sleep after this long with nothing to do; the mesh's work wakes it)"));
                return;
            };
            if let Err(e) = mesh_pair::may_manage() {
                history.push(alloc::format!("Error: {}", e));
                return;
            }
            history.push(alloc::format!("  {}", set_mesh_sleep(m)));
            history.extend(crate::net::mesh_sleep::status_lines().into_iter().skip(1));
        }
        "WAKE" => match typed.get(2) {
            Some(name) => history.push(match crate::net::mesh_sleep::wake_named(name) {
                Some(n) => alloc::format!("  Waking {}. It takes a few seconds.", n),
                None => String::from("Error: no paired PC of that name said it was going to sleep (MESH SLEEP lists them)"),
            }),
            None => history.push(String::from("Usage: MESH WAKE [name] (MESH SLEEP lists the PCs asleep)")),
        },
        "ALLOW" | "DENY" => {
            // Someone at this machine, signed in: the app's work leaving it
            // is the user's call (pairing the nodes was an administrator's).
            if crate::security::access::REMOTE.load(core::sync::atomic::Ordering::Acquire) {
                history.push(String::from("Error: this can't be done from another machine"));
                return;
            }
            if !crate::security::users::SESSION.lock().logged_in {
                history.push(String::from("Error: sign in first"));
                return;
            }
            let Some(id) = typed.get(2) else {
                history.push(alloc::format!("Usage: MESH {} [app id]{} (MESH JOBS lists the apps that asked)", sub, if sub == "ALLOW" { " [ONCE]" } else { "" }));
                return;
            };
            if sub == "ALLOW" {
                // Kept across restarts when an administrator says so.
                let once = parts.get(3) == Some(&"ONCE") || mesh_pair::may_manage().is_err();
                if let Err(e) = crate::net::mesh_kernel::allow(id, once) {
                    history.push(alloc::format!("Error: {}", e));
                    return;
                }
                let how = if once { "until this machine restarts" } else { "from now on (MESH DENY takes it back)" };
                crate::security::access::seclog(&alloc::format!("mesh: {} may send work to paired nodes {}", id, if once { "this boot" } else { "from now on" }));
                history.push(alloc::format!("  {} may send work to paired nodes {}.", id, how));
            } else if crate::net::mesh_kernel::deny(id) {
                crate::security::access::seclog(&alloc::format!("mesh: {} may no longer send work to paired nodes", id));
                history.push(alloc::format!("  {}'s work stays on this machine again.", id));
            } else {
                history.push(alloc::format!("  {} wasn't allowed.", id));
            }
        }
        _ => history.push(String::from("Usage: MESH [STATUS] | MESH PAIR [peerN|ip] | MESH PAIR CONFIRM|CANCEL|STATUS | MESH PAIRED | MESH UNPAIR [fingerprint] | MESH RESET | MESH SYNC [ON|OFF] | MESH ROLE [role] [node] | MESH LINK [hub|CONTROLLER] [node] | MESH JOBS | MESH SHARE [ASK|ALL|OFF] | MESH GAIN [ANY|per cent] | MESH SLEEP [OFF|minutes] | MESH WAKE [name] | MESH ALLOW [app id] [ONCE] | MESH DENY [app id]")),
    }
}

/// MESH SHARE and the mesh manager's button: which apps' work may leave.
pub fn set_mesh_share(p: crate::sched::scheduler::OffloadPolicy) -> &'static str {
    use crate::sched::scheduler::OffloadPolicy;
    crate::net::mesh_config::set_share(p);
    let (what, m) = match p {
        OffloadPolicy::Ask => ("ask", "Apps share work once you allow them (MESH ALLOW)."),
        OffloadPolicy::Always => ("all", "Every app that can share work may send it to your paired PCs."),
        OffloadPolicy::Disabled => ("off", "Apps' work stays on this PC."),
    };
    crate::security::access::seclog(&alloc::format!("mesh: sharing set to {}", what));
    m
}

/// MESH GAIN and the mesh manager's button.
pub fn set_mesh_gain(percent: u32) -> String {
    crate::net::mesh_config::set_gain(percent);
    match percent {
        0 => String::from("Work is shared whenever that is faster at all."),
        g => alloc::format!("Work this PC gives or takes has to make a job {}% faster.", g),
    }
}

/// MESH SLEEP and the mesh manager's button.
pub fn set_mesh_sleep(minutes: u32) -> String {
    crate::net::mesh_config::set_sleep_after(minutes);
    match minutes {
        0 => String::from("This PC stays awake."),
        m => alloc::format!("This PC sleeps after {} minute(s) with nothing to do, and wakes for the mesh's work.", m),
    }
}

fn mesh_pair_view(v: &crate::net::mesh_pair::View, history: &mut Vec<String>) {
    use crate::net::mesh_pair::{format_code, Phase};
    let who = v.peer.as_ref().map(|p| alloc::format!("{} ({})", p.name, p.id.fingerprint())).unwrap_or_else(|| alloc::format!("{}", v.ip));
    match v.phase {
        Phase::Handshake => history.push(alloc::format!("  Pairing with {}: connecting...", v.ip)),
        Phase::Confirm => {
            history.push(alloc::format!("  Pairing with {}", who));
            history.push(alloc::format!("  Code: {}", format_code(v.code.unwrap_or(0))));
            history.push(alloc::format!("  Confirmed here: {}   on the other machine: {}",
                if v.local_ok { "yes" } else { "no (MESH PAIR CONFIRM)" }, if v.remote_ok { "yes" } else { "not yet" }));
        }
        Phase::Paired => history.push(alloc::format!("  Paired with {}.", who)),
        Phase::Failed => history.push(alloc::format!("  Pairing with {} didn't finish: {}.", who, v.why)),
    }
}

fn execute_command(cmd: &str, history: &mut Vec<String>) {
    // `parts`: the words in capitals, for the command word and keywords
    // (LIST, ON, SAVE...). `typed`: the same words as typed, for what keeps
    // its case: paths, names, text. (Upper-casing never adds or removes
    // whitespace, so the two line up word for word.)
    let upper = cmd.to_uppercase();
    let parts: Vec<&str> = upper.split_whitespace().collect();
    if parts.is_empty() { return; }
    let words: Vec<&str> = cmd.split_whitespace().collect();
    let typed: &[&str] = if words.len() == parts.len() { &words } else { &parts };

    match parts[0] {
        // -----| help |-----
        "HELP" => {
            history.push(String::from("VEILOS shell commands (type them in any case):"));
            history.push(String::from(" Files:   LS [path]  CAT [file]  HEAD [file]  MKDIR [dir]  CP [from] [to]  RM [file]  PWD"));
            history.push(String::from("          ZIP <archive> <file or folder>...  UNZIP [-L|-T|-O] <archive> [folder]"));
            history.push(String::from(" Disks:   VOLUME  VOLUME <path> WRITE ON|OFF  (exFAT sticks; administrators)"));
            history.push(String::from(" Procs:   PS  KILL [pid]  CAPS [pid]"));
            history.push(String::from(" HW:      DEVICES  USB  INSTALL  UPDATE  DISPLAYS  SLOTS  WORKERS  GPUTEST  SOUND [volume|TEST|OUTPUT]  BT [SCAN|PAIR|PLAY|STOP]  CPU  RUN"));
            history.push(String::from(" Apps:    PKG [LIST]  PKG INFO|INSTALL <file.vpk>  PKG REMOVE <app id> [ALL]  PKG FORGET <app id>"));
            history.push(String::from(" Browser: BROWSER [CHECK|GET|CANCEL|REMOVE|OPEN]  (Brave, from its maker)"));
            history.push(String::from(" Debug:   TRACE [n]  PROFILE [START|STOP|REPORT]  DBG [ATTACH|BP] [pid/addr]"));
            history.push(String::from(" Policy:  POLICY  POLICY SET [profile] [pid]  MODE [SECURITY|PERFORMANCE|APP pid SECURITY|PERFORMANCE|FOLLOW|DONE]"));
            history.push(String::from(" Firewall: FIREWALL  FIREWALL ALLOW|DENY IN|OUT|BOTH TCP|UDP|ANY port|ANY [program.exe]  FIREWALL REMOVE n"));
            history.push(String::from(" SDK:     SDK INFO  SDK CALLS  APPLOG [app]  APPUI [RELOAD app]  HW [APPS|SIMULATE cpus|OFF]  (native apps' log, windows, CPUs)"));
            history.push(String::from(" Tests:   FUZZ [KERNEL|SYSCALL]  AUDIT  STRESS DRIVERS"));
            history.push(String::from(" Dist:    UPDATE [disk|STATUS]  DOCS [LIST|READ path]"));
            history.push(String::from(" Users:   WHOAMI  USERS  USERADD  USERDEL  USERMOD  PASSWD  UNLOCK  GUEST ON|OFF  ELEVATE  SIGNIN  LOGOUT"));
            history.push(String::from(" Owners:  OWNER <path>  CHOWN <path> <user|SHARED|SYSTEM>  GRANT <path> <user> <R|RW|NONE>"));
            history.push(String::from(" Keys:    KEYS STATUS  KEYS RECOVERY ON|OFF  KEYS ADMINSLOT ON|OFF  KEYS RECOVER  KEYS RELINK"));
            history.push(String::from(" Vaults:  VAULT  VAULT BIND <app id> <exe>  VAULT DELETE <app id> CONFIRM"));
            history.push(String::from(" Util:    ECHO  DATE [SET]  TZ [LIST|SET|RTC]  KEYBOARD [LIST|SET|NEXT|SIGNIN]  UPTIME  CPU  FREE  COUNTERS  NET [STATUS|SET|DNS]  PEERS  DMESG [text]"));
            history.push(String::from(" Wi-Fi:   WIFI [STATUS|UP|SCAN]"));
            history.push(String::from(" Power:   REBOOT  REBOOT [ACPI|CF9|KBD|TRIPLE]  (one reset method, to check a machine)"));
            history.push(String::from("          SLEEP  SLEEP STATUS  SLEEP INPUT [ON|KEYBOARD|OFF]  SLEEP TEST  BATTERY  TEMPS [SAVE]  BRIGHTNESS [5-100]"));
            history.push(String::from("          RECOVERY  RECOVERY SAFE  (restart in safe mode)  RECOVERY DRIVERS  RECOVERY DRIVER <name> ON|OFF"));
            history.push(String::from(" Mesh:    PING [ip]  EXEC [id/alias] [cmd] [args]  DFSGET [id/alias] [path] [local]  DFSPUT [local] [id/alias] [path]  (see PEERS for aliases like peer1)"));
            history.push(String::from("          MESH [STATUS]  MESH PAIR [peerN|ip]  MESH PAIR CONFIRM|CANCEL  MESH PAIRED  MESH UNPAIR [fingerprint]  MESH RESET  MESH SYNC [ON|OFF]"));
            history.push(String::from("          MESH ROLE [role] [node]  MESH LINK [hub|CONTROLLER] [node]  MESH SHARE [ASK|ALL|OFF]  MESH GAIN [ANY|percent]  MESH ALLOW [app id] [ONCE]  MESH DENY <app id>"));
            history.push(String::from(" Offload: THREADS  BROKER STATUS  CHECKPOINT LIST"));
            history.push(String::from("          OFFLOAD <peer> <cmd>  CAPSULE TEST"));
            history.push(String::from("          MESH_OFFLOAD_APPROVE <job_hex>  MESH_OFFLOAD_DENY <job_hex>"));
            history.push(String::from(" UI:      OPEN [TERMINAL|EXPLORER|LAUNCHER]  CLEAR"));
            history.push(String::from(" Editing: Up/Down earlier commands  Tab completes  Left/Right, Home/End, Ctrl+arrows  Esc clears"));
        }

        // -----| filesystem |-----
        "LS" => {
            let raw_path = if typed.len() > 1 { typed[1] } else { "/" };
            let path = normalize_path(raw_path);
            if !may(&path, Op::Read, history) { return; }
            let vfs = &VFS;
            match vfs.list_dir(&path) {
                Ok(entries) => {
                    history.push(alloc::format!("  {}", path));
                    for e in entries {
                        let s = if e.file_type == crate::fs::vfs::FileType::Directory {
                            alloc::format!("  [DIR]  {}", e.name)
                        } else {
                            alloc::format!("  [FILE] {}  ({} B)", e.name, e.size)
                        };
                        history.push(s);
                    }
                }
                Err(_) => history.push(alloc::format!("Error: can't read '{}'", path)),
            }
        }
        "CAT" => {
            if parts.len() < 2 { history.push(String::from("Usage: CAT [file]")); return; }
            let path = normalize_path(typed[1]);
            if !may(&path, Op::Read, history) { return; }
            match VFS.read_file(&path) {
                Ok(bytes) => {
                    // In its encoding (UTF-8, UTF-16 or ANSI).
                    match crate::userland::text_encoding::decode(&bytes) {
                        Some((s, _)) => {
                            for line in s.lines() {
                                history.push(String::from(line));
                            }
                        }
                        None => {
                            history.push(alloc::format!("[binary file: {} bytes]", bytes.len()));
                            // Show hex dump of first 128 bytes.
                            for (i, chunk) in bytes.chunks(16).enumerate() {
                                if i >= 8 {
                                    history.push(String::from("... (HEAD shows more)"));
                                    break;
                                }
                                let mut hex = String::new();
                                for b in chunk {
                                    hex.push_str(&alloc::format!("{:02X} ", b));
                                }
                                history.push(alloc::format!("  {:04X}: {}", i * 16, hex));
                            }
                        }
                    }
                }
                Err(_) => history.push(alloc::format!("Error: can't read '{}'", path)),
            }
        }
        "HEAD" => {
            if parts.len() < 2 { history.push(String::from("Usage: HEAD [file] [lines]")); return; }
            let path = normalize_path(typed[1]);
            if !may(&path, Op::Read, history) { return; }
            let max_lines = parts.get(2).and_then(|s| s.parse::<usize>().ok()).unwrap_or(10);
            match VFS.read_file(&path) {
                Ok(bytes) => {
                    match crate::userland::text_encoding::decode(&bytes) {
                        Some((s, _)) => {
                            for line in s.lines().take(max_lines) {
                                history.push(String::from(line));
                            }
                        }
                        None => history.push(alloc::format!("[binary file: {} bytes]", bytes.len())),
                    }
                }
                Err(_) => history.push(alloc::format!("Error: can't read '{}'", path)),
            }
        }
        "PWD" => history.push(String::from("/")),
        "MKDIR" => {
            if parts.len() < 2 { history.push(String::from("Usage: MKDIR [dir]")); return; }
            let path = normalize_path(typed[1]);
            if !may(&path, Op::Write, history) { return; }
            match VFS.create_dir(&path) {
                Ok(_)  => {
                    crate::security::access::note_created(crate::security::access::session_uid(), &path);
                    history.push(alloc::format!("mkdir: created directory '{}'", path));
                }
                Err(crate::fs::vfs::VfsError::FileNotFound) =>
                    history.push(alloc::format!("mkdir: cannot create '{}': parent directory does not exist", path)),
                Err(_) =>
                    history.push(alloc::format!("mkdir: cannot create '{}': filesystem is read-only or unsupported", path)),
            }
        }
        // CP <from> <to>: a file's copy (a folder as <to>: into it, same name).
        "CP" => {
            if parts.len() < 3 { history.push(String::from("Usage: CP [from] [to]")); return; }
            let from = normalize_path(typed[1]);
            let mut to = normalize_path(typed[2]);
            if VFS.stat(&to).is_some_and(|s| s.is_dir) {
                let name = from.rsplit('/').next().unwrap_or("");
                to = alloc::format!("{}/{}", to.trim_end_matches('/'), name);
            }
            if !may(&from, Op::Read, history) || !may(&to, Op::Write, history) { return; }
            if VFS.stat(&from).is_some_and(|s| s.is_dir) {
                history.push(alloc::format!("cp: '{}' is a folder (CP copies files)", from));
                return;
            }
            let data = match VFS.read_file(&from) {
                Ok(d) => d,
                Err(_) => { history.push(alloc::format!("cp: cannot read '{}'", from)); return; }
            };
            let new = VFS.stat(&to).is_none();
            match VFS.write_file(&to, &data) {
                Ok(()) => {
                    if new {
                        crate::security::access::note_created(crate::security::access::session_uid(), &to);
                    }
                    history.push(alloc::format!("cp: copied {} bytes to '{}'", data.len(), to));
                }
                Err(crate::fs::vfs::VfsError::FileNotFound) =>
                    history.push(alloc::format!("cp: cannot write '{}': its folder does not exist", to)),
                Err(crate::fs::vfs::VfsError::InUse) =>
                    history.push(alloc::format!("cp: cannot write '{}': a program is running from it", to)),
                Err(_) =>
                    history.push(alloc::format!("cp: cannot write '{}': filesystem is read-only or unsupported", to)),
            }
        }
        "RM" => {
            if parts.len() < 2 { history.push(String::from("Usage: RM [file]")); return; }
            let path = normalize_path(typed[1]);
            if !may(&path, Op::Delete, history) { return; }
            match VFS.delete_file(&path) {
                Ok(_)  => history.push(alloc::format!("rm: removed '{}'", path)),
                Err(crate::fs::vfs::VfsError::FileNotFound) =>
                    history.push(alloc::format!("rm: cannot remove '{}': no such file", path)),
                Err(crate::fs::vfs::VfsError::IsDirectory) =>
                    history.push(alloc::format!("rm: cannot remove '{}': directory not empty", path)),
                Err(crate::fs::vfs::VfsError::InUse) =>
                    history.push(alloc::format!("rm: cannot remove '{}': a program is running from it", path)),
                Err(_) =>
                    history.push(alloc::format!("rm: cannot remove '{}': filesystem is read-only or unsupported", path)),
            }
        }

        "ZIP" | "UNZIP" => history.extend(crate::gui::archive_ops::command(cmd)),

        // -----| process management |-----
        "PS" => {
            history.push(String::from("  PID  NAME            ALIVE  CAPS"));
            let pm = crate::sched::process::PROCESSOR.lock();
            for p in &pm.processes {
                let caps = p.capabilities.lock().effective;
                history.push(alloc::format!("  {:3}  {:15} {}  {:#018x}",
                    p.pid, p.name, if p.is_alive() { "yes" } else { "no" }, caps));
            }
            if pm.processes.is_empty() { history.push(String::from("  (no processes)")); }
        }
        "KILL" => {
            if parts.len() < 2 { history.push(String::from("Usage: KILL [pid]")); return; }
            if let Ok(pid) = parts[1].parse::<u32>() {
                // As the Task Manager's End task: the process's threads are
                // stopped (setting its exit code alone left them running),
                // and only your own unless you're an administrator.
                match crate::userland::task_manager::end_task(pid) {
                    Ok(name) => history.push(alloc::format!("Ended {} (PID {})", name, pid)),
                    Err(e) => history.push(alloc::format!("Not ended: {}", e)),
                }
            } else {
                history.push(String::from("Error: that isn't a PID"));
            }
        }
        "CAPS" => {
            let pid = if parts.len() > 1 { parts[1].parse::<u32>().unwrap_or(0) } else { 0 };
            if let Some(p) = crate::sched::process::PROCESSOR.lock().find(pid) {
                let caps = p.capabilities.lock();
                history.push(alloc::format!("  Capabilities of PID {}:", pid));
                for name in caps.describe_effective() {
                    history.push(alloc::format!("    + {}", name));
                }
            } else {
                history.push(alloc::format!("Error: no process with PID {}", pid));
            }
        }

        // -----| policy |-----
        "POLICY" => {
            if parts.len() >= 3 && parts[1] == "SET" {
                let profile = typed[2];
                let pid = parts.get(3).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
                match crate::security::sandbox::POLICY_ENGINE.lock().apply_profile(pid, profile) {
                    Ok(_)  => history.push(alloc::format!("Applied '{}' to PID {}", profile, pid)),
                    Err(e) => history.push(alloc::format!("Error: {}", e)),
                }
            } else {
                let mode = crate::security::policy::POLICY.lock().get_mode();
                history.push(alloc::format!("Current mode: {:?}", mode));
                let engine = crate::security::sandbox::POLICY_ENGINE.lock();
                history.push(alloc::format!("  Profiles: {}", engine.profiles.len()));
                for p in &engine.profiles {
                    history.push(alloc::format!("    - {}", p.name));
                }
            }
        }

        // -----| native packages (native/package.rs, NATIVE_ABI_DESIGN.md §11) |-----
        // PKG [LIST]: the apps installed for you, and IDs whose key stays
        // pinned. PKG INFO <file.vpk>: check a package and say what
        // installing it would do. PKG INSTALL <file.vpk>: install or update.
        // PKG REMOVE <id> [ALL]: the package's files (ALL: the folder).
        // PKG FORGET <id>: drop a removed app's pinned key.
        "PKG" => {
            let sub = parts.get(1).copied().unwrap_or("LIST");
            let arg = typed.get(2).copied().unwrap_or("");
            match sub {
                "LIST" => match crate::native::package::list() {
                    Ok(list) if list.is_empty() => history.push(String::from("  No apps installed for you (PKG INSTALL <file.vpk>).")),
                    Ok(list) => {
                        for r in list {
                            if r.installed {
                                history.push(alloc::format!("  {}  \"{}\" {}  {} file(s)  key {}", r.id, r.name, r.version, r.files(), r.fingerprint));
                            } else {
                                history.push(alloc::format!("  {}  (removed; key {} still pinned)", r.id, r.fingerprint));
                            }
                        }
                    }
                    Err(e) => history.push(alloc::format!("PKG: {}", e)),
                },
                "INFO" | "INSTALL" if !arg.starts_with('/') => {
                    history.push(alloc::format!("Usage: PKG {} <file.vpk, path from />", sub));
                }
                "INFO" | "INSTALL" => {
                    let then = if sub == "INFO" { crate::native::package::Then::Describe } else { crate::native::package::Then::Install };
                    match crate::native::package::check_in_background(arg, then) {
                        Ok(()) => history.push(String::from("  checking the package in the background; the desktop stays usable and the result comes here")),
                        Err(e) => history.push(alloc::format!("PKG: {}", e)),
                    }
                }
                "REMOVE" if !arg.is_empty() => {
                    let all = parts.get(3).copied() == Some("ALL");
                    match crate::native::package::remove(arg, all) {
                        Ok(m) => history.push(alloc::format!("PKG: {}", m)),
                        Err(e) => history.push(alloc::format!("PKG: {}", e)),
                    }
                }
                "FORGET" if !arg.is_empty() => match crate::native::package::forget(arg) {
                    Ok(m) => history.push(alloc::format!("PKG: {}", m)),
                    Err(e) => history.push(alloc::format!("PKG: {}", e)),
                },
                _ => history.push(String::from("Usage: PKG [LIST]  PKG INFO|INSTALL <file.vpk>  PKG REMOVE <app id> [ALL]  PKG FORGET <app id>")),
            }
        }

        // -----| trace log |-----
        "TRACE" => {
            let n = parts.get(1).and_then(|s| s.parse::<usize>().ok()).unwrap_or(10);
            let log = crate::sys::debugger::TRACE_LOG.lock();
            let events = log.recent(n);
            if events.is_empty() { history.push(String::from("  (no trace events)")); }
            for ev in events {
                history.push(alloc::format!("  [T+{}] pid={} {:?}/{:?} {}",
                    ev.tick, ev.pid, ev.level, ev.category, ev.message));
            }
        }

        // -----| performance profiler |-----
        "PROFILE" => {
            let sub = parts.get(1).copied().unwrap_or("REPORT");
            match sub {
                "START" => {
                    crate::sys::debugger::PROFILER.lock().enabled = true;
                    history.push(String::from("Profiler started"));
                }
                "STOP" => {
                    crate::sys::debugger::PROFILER.lock().enabled = false;
                    history.push(String::from("Profiler stopped"));
                }
                "RESET" => {
                    crate::sys::debugger::PROFILER.lock().reset();
                    history.push(String::from("Profiler reset"));
                }
                _ => {
                    // Print top 10 hot spots into history.
                    let prof = crate::sys::debugger::PROFILER.lock();
                    let hist = prof.histogram();
                    history.push(alloc::format!("  Top hotspots ({} samples):", prof.total_samples));
                    for (i, &(pid, rip, hits)) in hist.iter().take(8).enumerate() {
                        let pct = hits * 100 / prof.total_samples.max(1);
                        history.push(alloc::format!("  #{}: PID={} RIP={:#x} {}%",
                            i+1, pid, rip, pct));
                    }
                    if hist.is_empty() { history.push(String::from("  (no data - use PROFILE START)")); }
                }
            }
        }

        // -----| debugger |-----
        "DBG" => {
            let sub = parts.get(1).copied().unwrap_or("STATUS");
            match sub {
                "ATTACH" => {
                    crate::sys::debugger::DEBUGGER.lock().attach();
                    history.push(String::from("Kernel debugger attached"));
                }
                "DETACH" => {
                    crate::sys::debugger::DEBUGGER.lock().detach();
                    history.push(String::from("Kernel debugger detached"));
                }
                "BP" => {
                    let addr = parts.get(2)
                        .and_then(|s| u64::from_str_radix(s.trim_start_matches("0X"), 16).ok())
                        .unwrap_or(0);
                    if addr == 0 { history.push(String::from("Usage: DBG BP [hex_addr]")); return; }
                    let set = crate::sys::debugger::DEBUGGER.lock().set_breakpoint(addr, 0, false);
                    history.push(if set {
                        alloc::format!("Breakpoint set at {:#x}", addr)
                    } else {
                        String::from("Error: the breakpoint table is full")
                    });
                }
                "BPS" => {
                    let bps = crate::sys::debugger::DEBUGGER.lock().breakpoints.list();
                    history.push(alloc::format!("  {} breakpoint(s):", bps.len()));
                    for bp in bps {
                        history.push(alloc::format!("    {:#x} pid={} hits={}", bp.addr, bp.pid, bp.hit_count));
                    }
                }
                "STATUS" => {
                    let dbg = crate::sys::debugger::DEBUGGER.lock();
                    history.push(alloc::format!("  Active: {}  State: {:?}", dbg.active, dbg.state));
                }
                _ => history.push(String::from("Usage: DBG [ATTACH|DETACH|BP|BPS|STATUS]")),
            }
        }

        // -----| SDK info |-----
        "SDK" => {
            let sub = parts.get(1).copied().unwrap_or("INFO");
            match sub {
                "INFO" => history.extend(crate::userland::toolchain::info_lines()),
                "CALLS" => history.extend(crate::userland::toolchain::call_lines()),
                _ => history.push(String::from("Usage: SDK [INFO|CALLS]")),
            }
        }

        // Native apps' activity log (native/log.rs): APPLOG [app id, or its
        // last part], the latest 40 lines.
        "APPLOG" => {
            let app = typed.get(1).copied().unwrap_or("");
            let lines = crate::native::log::lines_for(app, 40);
            if lines.is_empty() {
                history.push(if app.is_empty() {
                    String::from("No native app has run yet.")
                } else {
                    alloc::format!("Nothing logged for {} (APPLOG with no name lists every app).", app)
                });
            }
            // "<time> <app>" on a line, then the rest wrapped to the window.
            for l in &lines {
                match l.find(" pid ") {
                    Some(i) => {
                        history.push(String::from(&l[..i]));
                        history.extend(wrap_lines(&l[i + 1..]));
                    }
                    None => history.extend(wrap_lines(l)),
                }
            }
        }

        // Native apps' windows (native/ui.rs): APPUI lists them; APPUI
        // RELOAD <app id, its last part, or a window number> loads their
        // scripts again (the app's and the user's override).
        "APPUI" => match parts.get(1).copied() {
            None => {
                let lines = crate::native::ui::list();
                if lines.is_empty() {
                    history.push(String::from("No native app has a window open."));
                }
                for l in &lines {
                    history.extend(wrap_lines(l));
                }
            }
            Some("RELOAD") => match typed.get(2) {
                Some(what) => {
                    let n = crate::native::ui::reload_matching(what);
                    history.push(if n == 0 {
                        alloc::format!("No app window matches {} (APPUI lists them).", what)
                    } else {
                        alloc::format!("Reloaded {} window{}.", n, if n == 1 { "" } else { "s" })
                    });
                }
                None => history.push(String::from("Usage: APPUI RELOAD <app or window number>")),
            },
            _ => history.push(String::from("Usage: APPUI [RELOAD <app or window number>]")),
        },

        // -----| stability |-----
        "FUZZ" => {
            let sub = parts.get(1).copied().unwrap_or("STATUS");
            match sub {
                "KERNEL" => {
                    crate::sys::stability::KERNEL_FUZZER.enabled.store(true, Ordering::Relaxed);
                    crate::sys::stability::KERNEL_FUZZER.run_batch(200);
                    crate::sys::stability::KERNEL_FUZZER.report();
                    history.push(String::from("Kernel fuzz pass complete"));
                }
                "SYSCALL" => {
                    crate::sys::stability::SYSCALL_FUZZER.enabled.store(true, Ordering::Relaxed);
                    crate::sys::stability::SYSCALL_FUZZER.run_pass();
                    crate::sys::stability::SYSCALL_FUZZER.report();
                    history.push(String::from("Syscall fuzz pass complete"));
                }
                "STATUS" => {
                    history.push(alloc::format!("  KERNEL:  {} iters, {} failures",
                        crate::sys::stability::KERNEL_FUZZER.iterations.load(Ordering::Relaxed),
                        crate::sys::stability::KERNEL_FUZZER.failures.load(Ordering::Relaxed)));
                    history.push(alloc::format!("  SYSCALL: {} calls, {} anomalies",
                        crate::sys::stability::SYSCALL_FUZZER.iterations.load(Ordering::Relaxed),
                        crate::sys::stability::SYSCALL_FUZZER.panics.load(Ordering::Relaxed)));
                }
                _ => history.push(String::from("Usage: FUZZ [KERNEL|SYSCALL|STATUS]")),
            }
        }
        "AUDIT" => {
            crate::sys::stability::MEM_AUDITOR.run();
            crate::sys::stability::MEM_AUDITOR.report();
            let f = crate::sys::stability::MEM_AUDITOR.findings.lock();
            history.push(alloc::format!("AUDIT COMPLETE: {} findings", f.len()));
        }
        "STRESS" => {
            if parts.get(1).copied() == Some("DRIVERS") {
                crate::sys::stability::DRIVER_STRESS.run();
                history.push(String::from("Driver stress test complete"));
            } else {
                history.push(String::from("Usage: STRESS DRIVERS"));
            }
        }

        // -----| the browser (sys/browser, BROWSER_DESIGN.md) |-----
        "BROWSER" => {
            use crate::sys::browser;
            let r = match parts.get(1).copied() {
                None | Some("STATUS") => Ok(browser::status()),
                Some("CHECK") => browser::check().map(|_| String::from("Asking Brave's site. BROWSER shows what it says.")),
                Some("GET") => browser::get().map(|_| String::from("Getting it. BROWSER shows how far it is, BROWSER CANCEL stops it.")),
                Some("CANCEL") => browser::cancel().map(|_| String::from("Stopping.")),
                Some("REMOVE") => browser::remove().map(|_| String::from("Removing it.")),
                Some("OPEN") => { browser::start(); Ok(String::new()) }
                Some(_) => Err(String::from("BROWSER [STATUS]  BROWSER CHECK  BROWSER GET  BROWSER CANCEL  BROWSER REMOVE  BROWSER OPEN")),
            };
            history.extend(wrap_lines(&r.unwrap_or_else(|e| alloc::format!("BROWSER: {}", e))));
        }

        // -----| distribution / update |-----
        "UPDATE" => {
            // Online (sys/update): CHECK, DOWNLOAD, APPLY, CANCEL.
            // UPDATE <DISK>: upgrade the VEILOS installed on another disk
            // from this one, keeping its users and data (install.rs).
            // UPDATE STATUS: how far either is, and UPDATE alone: what there
            // is and the disks it could update.
            use crate::sys::update;
            let admin = users::authorize(Action::AdminTask).is_ok();
            let begun = |r: Result<(), String>, what: &str| match r {
                Ok(()) => alloc::format!("{} UPDATE STATUS shows how far it is.", what),
                Err(e) => alloc::format!("UPDATE: {}", e),
            };
            let said = |r: Result<String, String>| r.unwrap_or_else(|e| alloc::format!("UPDATE: {}", e));
            match parts.get(1).copied() {
                Some("STATUS") => {
                    for l in update::status() {
                        history.extend(wrap_lines(&l));
                    }
                    let s = crate::sys::install::state();
                    if !s.is_empty() { history.extend(wrap_lines(&alloc::format!("INSTALL or UPDATE <disk>: {}", s))) }
                }
                Some(_) if !admin => history.push(String::from("UPDATE: administrators only")),
                Some("CHECK") => history.extend(wrap_lines(&begun(update::check(), "Looking for a newer VEILOS."))),
                Some("DOWNLOAD") => history.extend(wrap_lines(&begun(update::download(), "Downloading. Nothing is installed until UPDATE APPLY."))),
                Some("APPLY") => history.extend(wrap_lines(&said(update::schedule()))),
                Some("CANCEL") => history.extend(wrap_lines(&said(update::cancel()))),
                Some("BACK") => history.extend(wrap_lines(&said(update::go_back()))),
                Some("TEST") => history.extend(wrap_lines(&match parts.get(2).copied() {
                    Some("ON") => said(update::set_test(true)),
                    Some("OFF") => said(update::set_test(false)),
                    _ => alloc::format!("Test builds are {}. UPDATE TEST ON or OFF changes that.", if update::wants_test() { "on" } else { "off" }),
                })),
                Some(disk) => match crate::sys::install::start_update(disk) {
                    Ok(()) => {
                        history.extend(wrap_lines(&alloc::format!(
                            "Updating VEILOS on {}: its boot partitions and system files are being replaced.                              Users, home folders and settings stay. UPDATE STATUS shows progress.",
                            disk
                        )));
                    }
                    Err(e) => history.extend(wrap_lines(&alloc::format!("UPDATE: {}", e))),
                },
                None => {
                    history.push(String::from("  Update this VEILOS from the internet: UPDATE CHECK, then DOWNLOAD, then"));
                    history.push(String::from("  APPLY (at the next start). UPDATE CANCEL throws a download away."));
                    history.push(String::from("  UPDATE TEST ON gets test builds instead; UPDATE BACK leaves one again."));
                    history.push(String::from("  Or upgrade the VEILOS installed on another disk to this build."));
                    history.push(String::from("  Keeps its users, home folders, Wi-Fi networks and settings. Disks:"));
                    let t = crate::sys::install::update_targets();
                    if t.is_empty() {
                        history.push(String::from("    (no other disk has a VEILOS volume)"));
                    }
                    history.extend(t);
                    history.push(String::from("  Usage: UPDATE <disk>   (e.g. UPDATE D0)"));
                    history.push(String::from("         UPDATE STATUS"));
                }
            }
        }

        // -----| documentation |-----
        "DOCS" => {
            let sub = parts.get(1).copied().unwrap_or("LIST");
            match sub {
                "LIST" => {
                    history.push(String::from("  Documentation pages:"));
                    for (path, title) in crate::userland::distribution::list_docs() {
                        history.push(alloc::format!("    {} — {}", path, title));
                    }
                }
                "READ" => {
                    let path = typed.get(2).copied().unwrap_or("");
                    if path.is_empty() { history.push(String::from("Usage: DOCS READ [path]")); return; }
                    match crate::userland::distribution::get_doc(path) {
                        Some(doc) => {
                            history.push(alloc::format!("=== {} ===", doc.title));
                            // The whole page: the terminal scrolls back (it
                            // used to stop after 15 lines, pointing at "full
                            // docs" there was no way to reach).
                            for line in doc.content.lines() {
                                history.push(String::from(line));
                            }
                        }
                        None => history.push(alloc::format!("No such page: '{}'", path)),
                    }
                }
                _ => history.push(String::from("Usage: DOCS [LIST|READ path]")),
            }
        }

        // -----| documentation |-----
        "VSH" => {
            if parts.len() < 2 {
                history.push(String::from("Usage: VSH [file_path | -c \"script line\"]"));
            } else if parts[1] == "-C" || parts[1] == "-c" {
                let script_line = typed[2..].join(" ");
                let mut eng = crate::vsh::vscript::GLOBAL_ENGINE.lock();
                for out in eng.execute(&script_line) {
                    history.push(out);
                }
            } else {
                let path = normalize_path(typed[1]);
                if !may(&path, Op::Read, history) { return; }
                match VFS.read_file(&path) {
                    Ok(bytes) => {
                        let script = core::str::from_utf8(&bytes).unwrap_or("");
                        let mut eng = crate::vsh::vscript::GLOBAL_ENGINE.lock();
                        for out in eng.execute(script) {
                            history.push(out);
                        }
                    }
                    Err(_) => history.push(alloc::format!("Error: can't read '{}'", path)),
                }
            }
        }

        // -----| original commands |-----
        "CLEAR" => { history.clear(); }

        // -----| renderer test card |-----
        "GFXTEST" => {
            let secs = parts.get(1).and_then(|s| s.parse::<u64>().ok()).unwrap_or(8);
            if secs == 0 {
                crate::gfx::render2d_kernel::hide_test_card();
                history.push(String::from("GFXTEST: hidden"));
            } else {
                crate::gfx::render2d_kernel::show_test_card(secs);
                history.push(String::from("GFXTEST: drawing the renderer test card (cycle counts go to the serial log)"));
            }
        }
        // -----| fonts |-----
        "FONTS" => {
            let (ok, bad) = crate::gfx::render2d_kernel::load_fonts();
            history.push(alloc::format!("FONTS: {} loaded, {} failed (details on the serial log)", ok, bad));
        }

        // -----| Phase 18: user management |-----
        "WHOAMI" => {
            let s = crate::security::users::SESSION.lock();
            if s.logged_in {
                let db = crate::security::users::USER_DB.lock();
                match db.find(&s.username) {
                    Some(u) => history.push(alloc::format!("  {} \"{}\" (uid {}, {})",
                        u.username, u.display_name, u.uid, u.role.name())),
                    None => history.push(alloc::format!("  {} (unknown)", s.username)),
                }
            } else {
                history.push(String::from("  not logged in"));
            }
        }
        "LOGOUT" => {
            // Asks this user's programs to close, then ends them and closes
            // their windows (gui::session_end).
            crate::gui::session_end::request(crate::gui::session_end::Action::SignOut);
        }
        // Account commands are checked by users::authorize (the signed-in
        // user's rights), before USER_DB is locked: authorize locks it itself.
        // Passwords are never typed on the command line: the terminal app asks
        // for them with hidden input (userland/apps.rs, SecretPrompt) and calls
        // the account_* functions below.
        "USERADD" => {
            history.push(String::from("Usage: USERADD <username> [admin|standard|guest]"));
            history.push(String::from("  type it in a terminal window: the password is asked for, hidden"));
        }
        "PASSWD" => {
            history.push(String::from("Usage: PASSWD             change your own password"));
            history.push(String::from("       PASSWD <username>  reset another account's (admins)"));
            history.push(String::from("  passwords are asked for, hidden, not typed on the command line"));
        }
        "USERDEL" => {
            if parts.len() != 2 {
                history.push(String::from("Usage: USERDEL <username>"));
                return;
            }
            if let Err(e) = users::authorize(Action::DeleteUser(typed[1])) {
                history.push(alloc::format!("userdel: {}", e));
                return;
            }
            match users::USER_DB.lock().remove(typed[1]) {
                Ok(_)  => {
                    crate::security::access::seclog(&alloc::format!("deleted account '{}'", typed[1]));
                    history.push(alloc::format!("userdel: removed '{}'", typed[1]));
                }
                Err(e) => history.push(alloc::format!("userdel: {}", e)),
            }
        }
        "UNLOCK" => {
            // Clears failed sign-ins and the delay they brought.
            if parts.len() != 2 {
                history.push(String::from("Usage: UNLOCK <username>"));
                return;
            }
            if let Err(e) = users::authorize(Action::UnlockUser(typed[1])) {
                history.push(alloc::format!("unlock: {}", e));
                return;
            }
            let mut db = users::USER_DB.lock();
            if let Some(u) = db.find_mut(typed[1]) {
                u.unlock();
                let name = u.username.clone();
                db.save();
                drop(db);
                crate::security::access::seclog(&alloc::format!("cleared the sign-in delay of '{}'", name));
                history.push(alloc::format!("unlock: '{}' can sign in again without waiting", name));
            } else {
                history.push(alloc::format!("unlock: user '{}' not found", typed[1]));
            }
        }
        "USERMOD" => history.extend(usermod(&typed[1..])),
        "ELEVATE" => {
            // The password is asked for, hidden, by the terminal app.
            history.push(String::from("Usage: ELEVATE   (your password is asked for, hidden; admin actions then go ahead for 10 minutes)"));
        }
        "OWNER" | "CHOWN" | "GRANT" => history.extend(ownership_command(parts[0], &typed[1..])),
        "SIGNIN" => history.extend(signin_command(&typed[1..])),
        "GUEST" => {
            // GUEST ON|OFF: the built-in guest account (admins).
            let on = match parts.get(1).map(|w| w.to_ascii_uppercase()).as_deref() {
                Some("ON") => true,
                Some("OFF") => false,
                _ => {
                    let state = users::USER_DB.lock().find("guest").is_some_and(|u| u.enabled);
                    history.push(alloc::format!("  guest account: {}  (GUEST ON|OFF)", if state { "on" } else { "off" }));
                    return;
                }
            };
            history.extend(usermod(&["guest", if on { "ENABLE" } else { "DISABLE" }]));
        }
        "USERS" => {
            // Admins see every account; anyone else only their own.
            let me = users::SESSION.lock().username.clone();
            let all = users::authorize(Action::ListAllUsers).is_ok();
            history.push(String::from("  USERNAME        UID   ROLE      STATE     STEPS FAILS LAST SIGN-IN"));
            let db = users::USER_DB.lock();
            for u in db.users.iter().filter(|u| all || u.username.eq_ignore_ascii_case(&me)) {
                let mut state = String::from(if u.enabled { "on" } else { "off" });
                if u.hidden { state.push_str(",hid"); }
                if u.auto_login { state.push_str(",auto"); }
                history.push(alloc::format!("  {:<15} {:<5} {:<9} {:<9} {:<5} {:<5} {}",
                    u.username, u.uid, u.role.name(), state, u.steps.len(), u.failed_attempts,
                    if u.last_login.is_empty() { "never" } else { u.last_login.as_str() },
                ));
            }
        }

        // -----| utility commands |-----
        "ECHO" => {
            history.push(typed[1..].join(" "));
        }
        "DATE" => {
            // The local date and time; DATE SET 2026-12-07 15:30[:00] sets
            // the clock (administrators).
            use crate::sys::timezone as tz;
            if parts.get(1).copied() == Some("SET") {
                let date = typed.get(2).copied().unwrap_or("");
                let time = typed.get(3).copied().unwrap_or("");
                let d: Vec<u32> = date.split('-').filter_map(|v| v.parse().ok()).collect();
                let t: Vec<u32> = time.split(':').filter_map(|v| v.parse().ok()).collect();
                if d.len() != 3 || !(2..=3).contains(&t.len()) {
                    history.push(String::from("Usage: DATE SET YYYY-MM-DD HH:MM[:SS]   (local time)"));
                    return;
                }
                let want = crate::gui::ui_runtime::DateTime {
                    year: d[0] as u16, month: d[1] as u8, day: d[2] as u8,
                    hour: t[0] as u8, minute: t[1] as u8, second: t.get(2).copied().unwrap_or(0) as u8,
                };
                match tz::set_clock(&want) {
                    Ok(()) => history.push(String::from("  The clock is set.")),
                    Err(e) => { history.push(alloc::format!("  Not set: {}", e)); return; }
                }
            }
            let now = crate::vsh::shell::wall_clock();
            let (bias, dst) = tz::bias_now(tz::utc_from_rtc(&crate::vsh::shell::rtc_now()));
            let z = tz::zone();
            history.push(alloc::format!("  {:04}-{:02}-{:02} {:02}:{:02}:{:02}  {} ({}{})",
                now.year, now.month, now.day, now.hour, now.minute, now.second,
                if dst { z.daylight_name } else { z.standard_name }, tz::offset_text(bias),
                if dst { ", daylight saving time" } else { "" }));
        }
        "TZ" => {
            // TZ: the time zone; TZ LIST; TZ SET <number or name>; TZ RTC
            // UTC|LOCAL (what the PC's clock chip keeps: LOCAL if it has
            // Windows too).
            use crate::sys::timezone as tz;
            match parts.get(1).copied() {
                Some("LIST") => {
                    for (i, z) in tz::ZONES.iter().enumerate() {
                        history.push(alloc::format!("  {:2}  {}", i + 1, z.display));
                    }
                }
                Some("SET") => {
                    let want = typed[2..].join(" ");
                    let pick = want.parse::<usize>().ok().and_then(|n| n.checked_sub(1))
                        .or_else(|| tz::ZONES.iter().position(|z| z.key.eq_ignore_ascii_case(&want)))
                        .or_else(|| {
                            let w = want.to_ascii_lowercase();
                            tz::ZONES.iter().position(|z| !w.is_empty() && z.display.to_ascii_lowercase().contains(&w))
                        });
                    match pick.map(tz::set_zone) {
                        Some(Ok(())) => history.push(alloc::format!("  Time zone: {}", tz::zone().display)),
                        Some(Err(e)) => history.push(alloc::format!("  {}", e)),
                        None => history.push(String::from("  No such time zone: TZ LIST shows them")),
                    }
                }
                Some("RTC") => {
                    let local = match parts.get(2).copied() {
                        Some("LOCAL") => true,
                        Some("UTC") => false,
                        _ => { history.push(String::from("Usage: TZ RTC UTC|LOCAL")); return; }
                    };
                    match tz::set_rtc_local(local) {
                        Ok(()) => history.push(alloc::format!("  The clock chip keeps {}.", if local { "local time" } else { "UTC" })),
                        Err(e) => history.push(alloc::format!("  Not changed: {}", e)),
                    }
                }
                _ => {
                    history.push(alloc::format!("  {}", tz::zone().display));
                    history.push(alloc::format!("  The clock chip keeps {}. TZ LIST, TZ SET <n>, TZ RTC UTC|LOCAL",
                        if tz::rtc_local() { "local time" } else { "UTC" }));
                }
            }
        }
        "UPTIME" => {
            let ms   = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
            let secs = ms / 1_000;
            history.push(alloc::format!("  Up {} h {} m {} s", secs/3600, (secs/60)%60, secs%60));
            let s = crate::security::users::SESSION.lock();
            if s.logged_in {
                history.push(alloc::format!("  Session: {} m {} s",
                    s.duration_secs()/60, s.duration_secs()%60));
            }
        }
        "CPU" => {
            // Speed, idle state and temperatures (arch/cpupower.rs).
            for part in crate::arch::cpupower::summary().split("; ") {
                history.push(alloc::format!("  {}", part));
            }
            match crate::arch::cpupower::package_temp() {
                Some(t) => history.push(alloc::format!("  Package {} C", t)),
                None => history.push(String::from("  No temperature sensor")),
            }
            for (cpu, t, mhz, busy) in crate::arch::cpupower::cores() {
                history.push(alloc::format!("  CPU {}: {} C, {}% busy, {} MHz while running", cpu, t, busy, mhz));
            }
        }
        "WORKERS" => {
            // Worker-pool benchmark: 64 chunks of busy work, run on this CPU
            // alone and then spread over every CPU (workers::for_each).
            let (seq, par, per_cpu) = crate::sched::workers::benchmark(64, 2_000_000);
            history.push(alloc::format!("workers: 64 chunks  1 CPU {} ms  all CPUs {} ms  speedup {}.{}x",
                seq / 1000, par / 1000, seq / par.max(1), (seq * 10 / par.max(1)) % 10));
            history.push(alloc::format!("chunks run per CPU: {:?}", per_cpu));
        }
        "KEYS" => {
            // KEYS: the keys in memory. KEYS TEST: save a new key and encrypt a
            // file with it. KEYS CHECK: decrypt that file with the saved keys
            // (after a reboot and sign-in). See encryption.rs, Section 8.
            use crate::security::encryption as cen;
            let me = crate::security::users::SESSION.lock().username.clone();
            let file = alloc::format!("/home/{}/keytest.bin", me);
            let mut out: Vec<String> = Vec::new();
            match parts.get(1).copied() {
                Some("TEST") => {
                    let r = cen::cen_generate_key(cen::FeatureTag::new("selftest"), cen::SecurityLevel::Standard, None)
                        .and_then(|h| cen::cen_persist_key(h).map(|_| h))
                        .and_then(|h| cen::cen_encrypt(h, b"VEILOS key ledger test", None));
                    match r {
                        Ok(enc) => {
                            let ok = crate::fs::vfs::VFS.write_file(&file, &enc).is_ok();
                            out.push(alloc::format!("keys: saved a key; {} bytes encrypted to {} ({})", enc.len(), file, if ok { "written" } else { "write failed" }));
                        }
                        Err(e) => out.push(alloc::format!("keys: {}", e)),
                    }
                }
                Some("RELINK") | Some("RECOVER") | Some("RECOVERY") | Some("ADMINSLOT") | Some("OPEN") => {
                    // The passwords are asked for, hidden, by the terminal app
                    // (account_relink_keys, account_recover_keys,
                    // account_key_slot).
                    out.push(String::from("Usage: KEYS RELINK              old password -> current (asked for, hidden)"));
                    out.push(String::from("       KEYS OPEN                open them with your password (asked for, hidden)"));
                    out.push(String::from("       KEYS RECOVER             open them with your recovery key"));
                    out.push(String::from("       KEYS RECOVERY ON|OFF     make a recovery key (shown once) / remove it"));
                    out.push(String::from("       KEYS ADMINSLOT ON|OFF    let an admin reset keep your keys / not"));
                }
                Some("STATUS") => out.extend(account_key_status()),
                Some("CHECK") => {
                    let enc = crate::fs::vfs::VFS.read_file(&file).unwrap_or_default();
                    let keys = cen::cen_load_keys(cen::FeatureTag::new("selftest")).unwrap_or_default();
                    let hit = keys.iter().find_map(|&h| cen::cen_decrypt(h, &enc, None).ok());
                    out.push(match hit {
                        Some(p) => alloc::format!("keys: {} saved key(s); decrypted: {}", keys.len(), core::str::from_utf8(&p).unwrap_or("?")),
                        None => alloc::format!("keys: {} saved key(s); {} not decrypted", keys.len(), file),
                    });
                }
                _ => {
                    for h in cen::cen_list_keys(None) {
                        if let Some((f, level, algo, saved)) = cen::cen_key_info(h) {
                            out.push(alloc::format!("  {} {} {:?} {:?}{}", h, f.as_str(), level, algo, if saved { " saved" } else { "" }));
                        }
                    }
                    out.push(alloc::format!("keys: {} in memory", cen::cen_list_keys(None).len()));
                }
            }
            for l in out {
                crate::serial_println!("[KEYS] {}", l);
                history.push(l);
            }
        }
        "VAULT" => {
            // VAULT: the signed-in user's app vaults (sec.vault,
            // native/vault.rs). VAULT BIND <app id> <exe>: the vault opens for
            // that exe from now on (the app moved). VAULT DELETE <app id>
            // CONFIRM: its key and files go for good.
            use crate::native::vault;
            let arg = |i: usize| typed.get(i).map(|s| String::from(*s));
            let mut out: Vec<String> = Vec::new();
            match parts.get(1).copied() {
                Some("BIND") => match (arg(2), arg(3)) {
                    (Some(id), Some(exe)) if exe.starts_with('/') => {
                        out.push(match vault::bind(&id.to_ascii_lowercase(), &exe) {
                            Ok(()) => alloc::format!("vault: {} now opens for {}", id, exe),
                            Err(e) => alloc::format!("vault: not bound: {}", e),
                        });
                    }
                    _ => out.push(String::from("Usage: VAULT BIND <app id> <exe path from />")),
                },
                Some("DELETE") => match (arg(2), parts.get(3).copied()) {
                    (Some(id), Some("CONFIRM")) => out.push(match vault::delete(&id.to_ascii_lowercase()) {
                        Ok(n) => alloc::format!("vault: {}'s vault deleted ({} files)", id, n),
                        Err(e) => alloc::format!("vault: not deleted: {}", e),
                    }),
                    _ => out.push(String::from("Usage: VAULT DELETE <app id> CONFIRM   (its files can't be read again)")),
                },
                _ => match vault::list() {
                    Ok(list) => {
                        for v in &list {
                            match &v.exe {
                                Ok(exe) => out.push(alloc::format!("  {}  {} file(s), opens for {}", v.id, v.files, exe)),
                                Err(why) => out.push(alloc::format!("  {}  {} file(s), {}", v.id, v.files, why)),
                            }
                        }
                        out.push(alloc::format!("vault: {} app vault(s)", list.len()));
                    }
                    Err(e) => out.push(alloc::format!("vault: {}", e)),
                },
            }
            for l in out {
                crate::serial_println!("[VAULT] {}", l);
                history.push(l);
            }
        }
        "KEYBOARD" => {
            // KEYBOARD: the layouts (the first in use at sign-in) and the
            // one in use; KEYBOARD LIST: those there are; KEYBOARD SET de,us:
            // this user's; KEYBOARD NEXT: as Win+Space; KEYBOARD SIGNIN
            // (administrators): mine for the sign-in screen too.
            use crate::sys::keyboard_layout as kl;
            use nt_abi::kbd::LAYOUTS;
            match parts.get(1).copied() {
                Some("LIST") => {
                    for l in LAYOUTS.iter() {
                        history.push(alloc::format!("  {:8} {}", l.id, l.name));
                    }
                }
                Some("SET") => {
                    let want = typed[2..].join(" ");
                    let mut list = Vec::new();
                    for id in want.split([',', ' ']).filter(|s| !s.is_empty()) {
                        match nt_abi::kbd::by_id(id) {
                            Some(i) => list.push(i),
                            None => {
                                history.push(alloc::format!("  No layout {}: KEYBOARD LIST shows them", id));
                                return;
                            }
                        }
                    }
                    match kl::set_list(&list) {
                        Ok(()) => history.push(alloc::format!("  Keyboard: {}", kl::list_text(&kl::list()))),
                        Err(e) => history.push(alloc::format!("  Not changed: {}", e)),
                    }
                }
                Some("NEXT") => match kl::next() {
                    Some(i) => history.push(alloc::format!("  Now: {}", LAYOUTS[i].name)),
                    None => history.push(String::from("  There's only the one layout (KEYBOARD SET adds others).")),
                },
                Some("SIGNIN") => match kl::copy_to_signin() {
                    Ok(()) => history.push(alloc::format!("  The sign-in screen's: {}", kl::list_text(&kl::signin_layouts()))),
                    Err(e) => history.push(alloc::format!("  Not changed: {}", e)),
                },
                _ => {
                    history.push(alloc::format!("  {} (in use: {})", kl::list_text(&kl::list()), kl::info().name));
                    history.push(alloc::format!("  The sign-in screen's: {}", kl::list_text(&kl::signin_layouts())));
                    history.push(String::from("  KEYBOARD LIST, KEYBOARD SET <ids, first in use>, KEYBOARD NEXT (Win+Space), KEYBOARD SIGNIN"));
                }
            }
        }
        "SOUND" => {
            // SOUND [0-100]: the sound device, and the master volume;
            // SOUND TEST: a tone, one second left, then one second right; SOUND OUTPUT [n|AUTO]: the outputs, and
            // which one sound goes to (audio.rs).
            use crate::drivers::audio;
            match parts.get(1).copied() {
                Some("TEST") => {
                    if !audio::test_tone() {
                        history.push(String::from("  No sound device."));
                        return;
                    }
                    history.push(String::from("  Test tone: left for 1 s, then right"));
                    if audio::hdmi_present() {
                        // What a graphics card's sound does, kept on disk.
                        audio::log_hdmi();
                        crate::arch::time::delay_ms(50);
                        audio::log_hdmi();
                        save_kernel_log_now("sound test with a graphics card's sound");
                    }
                }
                Some("OUTPUT") => {
                    match parts.get(2).copied() {
                        Some("AUTO") => audio::set_output(0),
                        Some(n) => match n.parse::<usize>() {
                            Ok(n) if n >= 1 && n <= audio::outputs().len() => audio::set_output(n),
                            _ => { history.push(String::from("Usage: SOUND OUTPUT [n|AUTO]")); return; }
                        },
                        None => {}
                    }
                    for (i, (name, on)) in audio::outputs().iter().enumerate() {
                        history.push(alloc::format!("  {}  {}{}", i + 1, name, if *on { "  (on)" } else { "" }));
                    }
                    history.push(alloc::format!("  Chosen: {}", audio::output_choice_name()));
                }
                Some(v) => {
                    if let Ok(v) = v.parse::<u8>() {
                        audio::set_volume(v);
                    }
                }
                None => {}
            }
            history.push(alloc::format!("  {}", audio::describe()));
        }
        "RUN" => {
            // RUN [SECURITY|PERFORMANCE] <path>: start a Windows program (as
            // double-clicking it does), or with the word first, held in that
            // mode (as Open in Security/Performance Mode does).
            use crate::security::policy::PolicyMode;
            let (mode, at) = match parts.get(1).copied() {
                Some("SECURITY") => (Some(PolicyMode::Security), 2),
                Some("PERFORMANCE") => (Some(PolicyMode::Performance), 2),
                _ => (None, 1),
            };
            let Some(arg) = parts.get(at) else {
                history.push(String::from("Usage: RUN [SECURITY|PERFORMANCE] [path]  e.g. RUN /tests/w1test.exe"));
                return;
            };
            let path = arg.to_ascii_lowercase();
            let name = String::from(path.rsplit('/').next().unwrap_or(&path));
            match mode {
                None => {
                    history.push(alloc::format!("  starting {}", path));
                    crate::userland::apps::open_file_absolute(&path, &name);
                }
                Some(m) => {
                    if !crate::security::access::user_may(&path, crate::security::access::Op::Read) {
                        history.push(alloc::format!("  {}: not allowed", path));
                        return;
                    }
                    history.push(alloc::format!("  starting {} in {} Mode", path, crate::security::policy::mode_name(m)));
                    crate::userland::apps::run_program_in(&path, "", &name, Some(m));
                }
            }
        }
        "BT" | "BLUETOOTH" => {
            // BT: the Bluetooth adapter, connections, paired devices and
            // what the last scan found. BT SCAN | PAIR <n> | YES | NO |
            // VISIBLE | DISCONNECT | FORGET <n> (bt.rs).
            use crate::drivers::usb::bt;
            let word = parts.get(1).map(|w| w.to_ascii_uppercase());
            let arg = parts.get(2).copied().unwrap_or("");
            let done = match word.as_deref() {
                Some("SCAN") => Some(bt::scan().map(|_| "Scanning for 10 s; type BT afterwards to see what was found")),
                Some("PAIR") => Some(bt::pair(arg).map(|_| "Pairing; type BT to follow it (the other device may ask too)")),
                Some("YES") => Some(bt::answer(true).map(|_| "Accepted")),
                Some("NO") => Some(bt::answer(false).map(|_| "Refused")),
                Some("VISIBLE") => Some(bt::visible().map(|_| "Visible as VEILOS for 2 minutes: pair from the other device now")),
                Some("DISCONNECT") => Some(bt::disconnect().map(|_| "Disconnecting")),
                Some("FORGET") => Some(bt::forget(arg).map(|_| "Forgotten")),
                Some("PLAY") => Some(bt::play(arg, parts.get(3).copied().unwrap_or("")).map(|_| "Connecting; type BT to follow it")),
                Some("STOP") => Some(bt::stop().map(|_| "Stopping; sound goes back to the PC")),
                Some("ALL") => None,
                Some(_) => Some(Err(String::from("USAGE: BT [SCAN | ALL | PAIR <n> | YES | NO | VISIBLE | PLAY <n> [bitpool] | STOP | DISCONNECT | FORGET <n>]"))),
                None => None,
            };
            match done {
                Some(Ok(msg)) => history.push(alloc::format!("  {}", msg)),
                Some(Err(why)) => history.push(alloc::format!("  {}", why)),
                None => {}
            }
            history.extend(bt::describe(word.as_deref() == Some("ALL")));
        }
        "SLOTS" => {
            // PCIe hot-plug slots (hotplug.rs).
            history.extend(crate::hal::hotplug::describe());
        }
        "IOMMU" => {
            // The VT-d units, what's isolated, what DMA was blocked.
            // IOMMU ISOLATE bb:dd.f [ALL]: a test, put a device in the
            // isolated domain (ALL: first grant every page below 4 GiB).
            if parts.get(1).is_some_and(|w| w.eq_ignore_ascii_case("ISOLATE")) {
                let loc = parts.get(2).copied().unwrap_or("");
                let mut it = loc.split(|c| c == ':' || c == '.').map(|x| u8::from_str_radix(x, 16).ok());
                match (it.next().flatten(), it.next().flatten(), it.next().flatten()) {
                    (Some(b), Some(d), Some(f)) if crate::hal::vtd::active() => {
                        if parts.get(3).is_some_and(|w| w.eq_ignore_ascii_case("ALL")) {
                            crate::hal::vtd::grant(0, 1 << 20);
                        }
                        crate::hal::vtd::isolate(b, d, f);
                    }
                    (Some(_), Some(_), Some(_)) => history.push(String::from("  DMA remapping is off")),
                    _ => history.push(String::from("USAGE: IOMMU ISOLATE BB:DD.F [ALL]")),
                }
            }
            for l in crate::hal::vtd::report() {
                history.push(alloc::format!("  {}", l.trim_start_matches("[VT-d] ")));
            }
        }
        "DISPLAYS" => {
            // DISPLAYS: the heads behind the one logical display (HAL 7D);
            // DISPLAYS MODES n; DISPLAYS SET n WIDTHxHEIGHT; DISPLAYS MAIN n;
            // DISPLAYS MOVE n LEFT|RIGHT; DISPLAYS SCALE AUTO|100|200|300;
            // DISPLAYS KEEP / UNDO (a change is
            // undone in 15 s unless kept). n: 1 is the leftmost.
            use crate::gfx::graphics as g;
            let n = parts.get(2).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
            let done = |history: &mut Vec<String>, r: Result<(), &'static str>| match r {
                Ok(()) => history.push(String::from("  Changed. DISPLAYS KEEP keeps it; it's undone in 15 s otherwise.")),
                Err(e) => history.push(alloc::format!("  Not changed: {}", e)),
            };
            match parts.get(1).copied() {
                Some("MODES") => match g::heads_info().get(n.wrapping_sub(1)) {
                    Some(h) => {
                        let list: Vec<String> = h.modes.iter().map(|(w, hh)| alloc::format!("{}x{}", w, hh)).collect();
                        history.extend(wrap_lines(&alloc::format!("  Display {}: {}", n, list.join(" "))));
                        if let Some(why) = h.fixed {
                            history.push(alloc::format!("  Its mode can't be changed: {}", why));
                        }
                    }
                    None => history.push(String::from("Usage: DISPLAYS MODES <n>")),
                },
                Some("SET") => {
                    let mode = parts.get(3).and_then(|m| {
                        let (w, h) = m.split_once('X')?;
                        Some((w.parse::<usize>().ok()?, h.parse::<usize>().ok()?))
                    });
                    match mode {
                        Some(m) if n > 0 => done(history, g::set_mode_to(n, m)),
                        _ => history.push(String::from("Usage: DISPLAYS SET <n> <width>x<height>")),
                    }
                }
                Some("MAIN") if n > 0 => done(history, g::make_main(n)),
                Some("MOVE") if n > 0 => match parts.get(3).copied() {
                    Some("LEFT") => done(history, g::move_head(n, -1)),
                    Some("RIGHT") => done(history, g::move_head(n, 1)),
                    _ => history.push(String::from("Usage: DISPLAYS MOVE <n> LEFT|RIGHT")),
                },
                Some("SCALE") => match parts.get(2).copied() {
                    Some("AUTO") => done(history, g::set_scale(None)),
                    Some(p) => match p.trim_end_matches('%').parse::<u32>() {
                        Ok(p) => done(history, g::set_scale(Some(p))),
                        Err(_) => history.push(String::from("Usage: DISPLAYS SCALE AUTO|100|200|300")),
                    },
                    None => {
                        let (pct, auto, rec, _) = g::scale_info();
                        history.push(alloc::format!("  Scale: {}%{} (recommended {}%)", pct, if auto { ", automatic" } else { "" }, rec));
                    }
                },
                Some("KEEP") => match g::keep() {
                    Ok(()) => history.push(String::from("  Kept.")),
                    Err(e) => history.push(alloc::format!("  {}", e)),
                },
                Some("UNDO") => {
                    g::revert();
                    history.push(String::from("  Undone."));
                }
                _ => {
                    for (i, h) in g::heads_info().iter().enumerate() {
                        history.push(alloc::format!("  {}  ({}, at x={})", crate::vsh::system_api::display_text(i + 1, h), h.location, h.x));
                    }
                    history.extend(crate::gfx::graphics::describe_heads());
                    history.push(String::from("  DISPLAYS MODES n, SET n WxH, MAIN n, MOVE n LEFT|RIGHT, SCALE, KEEP, UNDO"));
                }
            }
        }
        "GPUTEST" => {
            // A gpu_driver batch through the logical GPU, checked and timed.
            for line in crate::gfx::gpu_driver::self_test() {
                crate::serial_println!("[GPU] {}", line);
                history.push(line);
            }
        }
        "INSTALL" => {
            // INSTALL: disks VEILOS could go on. INSTALL <DISK> ERASE: put
            // this system on it (install.rs). INSTALL STATUS: how far it is.
            let admin = users::authorize(Action::AdminTask).is_ok();
            match (parts.get(1).copied(), parts.get(2).copied()) {
                (Some("STATUS"), _) => {
                    let s = crate::sys::install::state();
                    if s.is_empty() { history.push(String::from("  No install has run.")) } else { history.extend(wrap_lines(&s)) }
                }
                (Some(_), Some("ERASE")) if !admin => history.push(String::from("INSTALL: administrators only")),
                (Some(disk), Some("ERASE")) => match crate::sys::install::start(disk) {
                    Ok(()) => {
                        history.push(alloc::format!("  Installing onto {}: EVERYTHING ON IT IS BEING ERASED.", disk));
                        history.push(String::from("  This takes a few minutes. INSTALL STATUS shows progress."));
                    }
                    Err(e) => history.extend(wrap_lines(&alloc::format!("INSTALL: {}", e))),
                },
                _ => {
                    history.push(String::from("  Put VEILOS on another disk, to start without the stick."));
                    history.push(String::from("  ERASES EVERYTHING on that disk. Disks:"));
                    let t = crate::sys::install::targets();
                    if t.is_empty() {
                        history.push(String::from("    (none besides the one VEILOS runs from)"));
                    }
                    history.extend(t);
                    history.push(String::from("  Usage: INSTALL <disk> ERASE   (e.g. INSTALL D2 ERASE)"));
                    history.push(String::from("         INSTALL STATUS"));
                    history.push(String::from("  Or in a window: Install VEILOS, in Search and Settings > System."));
                }
            }
        }
        "VOLUME" => {
            // VOLUME: what is mounted. VOLUME <path> WRITE ON|OFF: let an
            // exFAT stick be written to, until then (fs/volume_writes.rs).
            use crate::fs::volume_writes;
            let done = match (typed.get(1), parts.get(2).copied(), parts.get(3).copied()) {
                (None, ..) => {
                    history.extend(volume_writes::describe());
                    history.push(String::from("  Usage: VOLUME <path> WRITE ON|OFF   (exFAT only)"));
                    return;
                }
                (Some(p), Some("WRITE"), Some(on @ ("ON" | "OFF"))) => {
                    let path = normalize_path(p);
                    if on == "ON" {
                        users::authorize(Action::AdminTask)
                            .map_err(String::from)
                            .and_then(|_| volume_writes::turn_on(&path))
                            .map(|p| alloc::format!("{} can be written to now. Before unplugging it: VOLUME {} WRITE OFF", p, p))
                    } else {
                        // Anyone may: it only takes rights away.
                        volume_writes::turn_off(&path).map(|p| alloc::format!("{} is read-only again: safe to unplug", p))
                    }
                }
                _ => Err(String::from("usage: VOLUME <path> WRITE ON|OFF")),
            };
            let line = done.unwrap_or_else(|e| e);
            crate::serial_println!("[VOLUME] {}", line);
            history.extend(wrap_lines(&alloc::format!("VOLUME: {}", line)));
        }
        "DRIVER" => {
            // Windows kernel drivers (ntos, WDDM_DESIGN.md W1).
            let admin = users::authorize(Action::AdminTask).is_ok();
            match parts.get(1).copied() {
                Some("LOAD") | Some("UNLOAD") | Some("IOCTL") | Some("OPEN") if !admin => {
                    history.push(String::from("DRIVER: administrators only"));
                }
                Some("LOAD") | Some("UNLOAD") if DRIVER_LOADING.load(core::sync::atomic::Ordering::Acquire) => {
                    history.push(String::from("  DRIVER: a driver is still loading or unloading; its result comes here when it's done"));
                }
                Some("LOAD") => match parts.get(2) {
                    // Any further words are PCI hardware IDs (PCI\VEN_xxxx&DEV_xxxx)
                    // for a PnP driver, besides those in its .inf.
                    Some(p) => {
                        let ids: Vec<String> = parts.iter().skip(3).map(|s| s.to_ascii_uppercase()).collect();
                        let path = p.to_ascii_lowercase();
                        // Whether the IOMMU can get in a device's way (hal/vtd.rs).
                        for l in crate::hal::vtd::report() {
                            crate::serial_println!("{}", l);
                        }
                        history.push(driver_job("loading", path.clone(), "driver load", move || {
                            let mut out = Vec::new();
                            match crate::nt::ntos::image::load_with(&path, &ids) {
                                Ok((name, st, devices)) => {
                                    out.push(alloc::format!("  {}: DriverEntry returned {:#010X}", name, st as u32));
                                    if devices > 0 {
                                        out.push(alloc::format!("  {}: {} device(s) started", name, devices));
                                    }
                                }
                                Err(e) => out.push(alloc::format!("  DRIVER LOAD: {}", e)),
                            }
                            out
                        }));
                    }
                    None => history.push(String::from("Usage: DRIVER LOAD <path.sys> [PCI IDs]")),
                },
                Some("UNLOAD") => match parts.get(2) {
                    // On its own thread too: stopping a display driver waits
                    // on its interrupts, DPCs and work items like starting
                    // it does, and the desktop may be the one it presents.
                    Some(n) if crate::nt::ntos::image::is_loaded(&n.to_ascii_lowercase()) => {
                        let name = n.to_ascii_lowercase();
                        // Traced while it runs: the 15 s saves then sample its
                        // CPU and list its long waits (NVIDIA's stop never
                        // returned on the PC, with nothing to say where).
                        DRIVER_UNLOADING.store(true, core::sync::atomic::Ordering::Release);
                        crate::nt::dxgk::QUIET.store(true, core::sync::atomic::Ordering::Release);
                        let was = crate::nt::ntos::TRACE.swap(true, core::sync::atomic::Ordering::Relaxed);
                        history.push(driver_job("unloading", name.clone(), "driver unload", move || {
                            let line = match crate::nt::ntos::image::unload(&name) {
                                Ok(()) => alloc::format!("  {} unloaded", name),
                                Err(e) => alloc::format!("  DRIVER UNLOAD: {}", e),
                            };
                            crate::nt::ntos::TRACE.store(was, core::sync::atomic::Ordering::Relaxed);
                            DRIVER_UNLOADING.store(false, core::sync::atomic::Ordering::Release);
                            crate::nt::dxgk::QUIET.store(false, core::sync::atomic::Ordering::Release);
                            alloc::vec![line]
                        }));
                    }
                    Some(n) => history.push(alloc::format!("  DRIVER UNLOAD: {} isn't loaded", n)),
                    None => history.push(String::from("Usage: DRIVER UNLOAD <name>")),
                },
                Some("TRACE") => {
                    let on = parts.get(2).copied() != Some("OFF");
                    crate::nt::ntos::TRACE.store(on, core::sync::atomic::Ordering::Relaxed);
                    history.push(alloc::format!("  driver trace {} (serial log)", if on { "on" } else { "off" }));
                }
                Some("CALLS") => {
                    // DRIVER CALLS [N]: the last calls drivers made into VEILOS (traced loads only).
                    let n = parts.get(2).and_then(|n| n.parse().ok()).unwrap_or(60);
                    crate::nt::ntos::calltrace::dump("DRIVER CALLS", n);
                    history.push(alloc::format!("  the last {} driver calls are in the serial log", n));
                }
                Some("OPEN") => {
                    // DRIVER OPEN <\Device\X or \??\X>: IRP_MJ_CREATE, then CLOSE.
                    match parts.get(2).and_then(|n| crate::nt::ntos::io::device_by_name(n)) {
                        Some(dev) => {
                            let c = crate::nt::ntos::io::create_close(dev, crate::nt::ntos::io::IRP_MJ_CREATE);
                            let d = crate::nt::ntos::io::create_close(dev, crate::nt::ntos::io::IRP_MJ_CLOSE);
                            history.push(alloc::format!("  create {:#010X}, close {:#010X}", c as u32, d as u32));
                        }
                        None => history.push(String::from("  DRIVER OPEN: no such device")),
                    }
                }
                Some("IOCTL") => {
                    // DRIVER IOCTL <device> <code hex> [text]: METHOD_BUFFERED, shows the reply.
                    let dev = parts.get(2).and_then(|n| crate::nt::ntos::io::device_by_name(n));
                    let code = parts.get(3).and_then(|c| u32::from_str_radix(c.trim_start_matches("0X").trim_start_matches("0x"), 16).ok());
                    match (dev, code) {
                        (Some(dev), Some(code)) => {
                            let text = typed.get(4..).map(|p| p.join(" ")).unwrap_or_default();
                            let (st, out) = crate::nt::ntos::io::device_control(dev, code, text.as_bytes(), 256);
                            let shown: String = out.iter().map(|&b| if (32..127).contains(&b) { b as char } else { '.' }).collect();
                            let hex: String = out.iter().take(16).map(|b| alloc::format!("{:02X} ", b)).collect();
                            history.push(alloc::format!("  status {:#010X}, {} byte(s): \"{}\"  {}", st as u32, out.len(), shown, hex));
                        }
                        _ => history.push(String::from("Usage: DRIVER IOCTL <device name> <code hex> [text]")),
                    }
                }
                _ => {
                    let list = crate::nt::ntos::image::DRIVERS.lock();
                    if list.is_empty() {
                        history.push(String::from("  No Windows drivers loaded."));
                    }
                    for d in list.iter() {
                        history.push(alloc::format!("  {}  {} at {:#X} ({} KiB)", d.name, d.path, d.base, d.size / 1024));
                    }
                    drop(list);
                    history.extend(crate::nt::ntos::pnp::describe());
                    history.extend(crate::nt::dxgk::describe());
                    history.push(String::from("  Usage: DRIVER LOAD <path.sys> [PCI IDs] | UNLOAD <name> | OPEN <dev> | IOCTL <dev> <code> [text] | TRACE [off] | CALLS [n]"));
                }
            }
        }
        "USB" => {
            // xHCI controllers, how their events arrive, and their devices.
            history.extend(crate::drivers::usb::xhci::status());
        }
        "DEVICES" => {
            // Every PCI device and the driver bound to it (hal::describe).
            for line in crate::hal::describe() {
                history.push(line);
            }
        }
        "COUNTERS" => history.extend(crate::sys::counters::command(&parts[1..])),
        "FREE" => {
            let mib = |frames: usize| frames / 256;
            let total = crate::mm::memory::total_frame_count();
            let available = crate::mm::memory::available_frame_count();
            let heap = crate::mm::allocator::heap_blocks();
            history.push(alloc::format!("  Memory: {} MiB, {} in use, {} available ({} of it files kept until it's needed)",
                mib(total), mib(total.saturating_sub(available)), mib(available), mib(crate::fs::file_cache::kept())));
            history.push(alloc::format!("  The kernel's own: {} MiB in use, {} held, {} at most",
                heap.pages_used >> 20, heap.memory >> 20, crate::mm::allocator::heap_size() >> 20));
        }
        "NET" => {
            // NET [STATUS]; NET SET DHCP; NET SET STATIC <ip/prefix>
            // [gateway]; NET DNS AUTO | <server> [server...] (netconfig).
            use crate::net::netconfig::{self, Mode, Settings};
            let sub = parts.get(1).copied().unwrap_or("STATUS");
            let change = |history: &mut Vec<String>, new: Settings| match netconfig::set(new) {
                Ok(()) => history.push(String::from("  Set: it applies in a moment (NET STATUS).")),
                Err(e) => history.push(alloc::format!("  Not set: {}", e)),
            };
            match sub {
                "STATUS" => {
                    let cfg = crate::net::network::NETWORK_CONFIG.lock().clone();
                    let set = netconfig::settings();
                    history.push(alloc::format!("  Network: {}", if crate::net::network::is_ready() { "ONLINE" } else { "OFFLINE (no link, or no address yet)" }));
                    history.push(alloc::format!("  Address: {}/{} ({}; set to {})", cfg.ip.address(), cfg.ip.prefix_len(), cfg.source.name(),
                        match set.mode { Mode::Dhcp => "DHCP", Mode::Static { .. } => "static" }));
                    if let Some(gw) = cfg.gateway { history.push(alloc::format!("  Gateway: {}", gw)); }
                    let dns: Vec<String> = cfg.dns.iter().map(|d| alloc::format!("{}", d)).collect();
                    history.push(alloc::format!("  DNS:     {}{}", if dns.is_empty() { String::from("none") } else { dns.join(", ") },
                        crate::net::network::dns_origin(&set)));
                    // The NICs behind the one logical interface (HAL 7E).
                    history.extend(crate::net::network::nic_status());
                }
                "SET" => {
                    let mut new = netconfig::settings();
                    match parts.get(2).copied() {
                        Some("DHCP") => new.mode = Mode::Dhcp,
                        Some("STATIC") => {
                            let Some(ip) = typed.get(3).and_then(|v| netconfig::parse_cidr(v)) else {
                                history.push(String::from("Usage: NET SET STATIC <ip>/<prefix> [gateway]   e.g. NET SET STATIC 192.168.1.20/24 192.168.1.1"));
                                return;
                            };
                            let gateway = match typed.get(4) {
                                Some(g) => match netconfig::parse_ip(g) {
                                    Some(g) => Some(g),
                                    None => { history.push(alloc::format!("  Not an address: {}", g)); return; }
                                },
                                None => None,
                            };
                            new.mode = Mode::Static { ip, gateway };
                        }
                        _ => { history.push(String::from("Usage: NET SET DHCP | NET SET STATIC <ip>/<prefix> [gateway]")); return; }
                    }
                    change(history, new);
                }
                "DNS" => {
                    let mut new = netconfig::settings();
                    match parts.get(2).copied() {
                        Some("AUTO") => new.dns.clear(),
                        Some(_) => {
                            let mut list = Vec::new();
                            for v in &typed[2..] {
                                match netconfig::parse_ip(v) {
                                    Some(a) => list.push(a),
                                    None => { history.push(alloc::format!("  Not an address: {}", v)); return; }
                                }
                            }
                            new.dns = list.into_iter().take(4).collect();
                        }
                        None => { history.push(String::from("Usage: NET DNS AUTO | NET DNS <server> [server...]")); return; }
                    }
                    change(history, new);
                }
                _ => history.push(String::from("Usage: NET [STATUS] | NET SET DHCP | NET SET STATIC <ip/prefix> [gw] | NET DNS AUTO|<servers>")),
            }
        }
        "MESH" => mesh_command(&parts, &typed, history),
        "HW" => hw_command(&parts, &typed, history),
        "PEERS" => {
            let mesh = crate::net::distributed::NODE_MESH.lock();
            if mesh.peers.is_empty() {
                history.push(String::from(if crate::net::mesh_sleep::sleepers().is_empty() { "  No distributed peers discovered." } else { "  Every other PC is asleep:" }));
            }
            for s in crate::net::mesh_sleep::sleepers() {
                history.push(alloc::format!("    {}  id:{}  {} (MESH WAKE {})", s.name, s.id.to_hex(), crate::net::mesh_sleep::state_of(&s), s.name));
            }
            if !mesh.peers.is_empty() {
                history.push(alloc::format!("  {} peer(s):", mesh.peers.len()));
                let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
                for (i, (id, p)) in mesh.peers.iter().enumerate() {
                    let age_ms = now.saturating_sub(p.last_seen);
                    let trust = match (p.paired, p.identity) {
                        (true, Some(k)) => alloc::format!("paired {}", k.fingerprint()),
                        (false, Some(k)) => alloc::format!("NOT paired (key {})", k.fingerprint()),
                        _ => String::from("NOT paired (unsigned)"),
                    };
                    let ip = match p.via.and_then(|v| mesh.peers.get(&v)) {
                        Some(v) => alloc::format!("through {}", v.hostname),
                        None => alloc::format!("{}{}", p.ip, if crate::net::distributed::over_cable(p.ip) { " (cable)" } else { "" }),
                    };
                    history.push(alloc::format!("    peer{}  {}  id:{}  ip:{}  caps:{:#x}  seen:{}ms ago  {}",
                        i + 1, p.hostname, id.to_hex(), ip, p.capabilities, age_ms, trust));
                }
                let (open, all) = crate::net::mesh_relay::carried();
                if all > 0 {
                    history.push(alloc::format!("  Passing {} connection(s) between other PCs ({} so far)", open, all));
                }
                history.push(String::from("  (use \"peerN\" or the name instead of the full id in EXEC/DFSGET/DFSPUT; MESH PAIR peerN to pair)"));
            }
        }
        "DIAG" => {
            history.push(String::from("  === VEILOS diagnostics ==="));
            // Network status
            if crate::net::network::is_ready() {
                let cfg = crate::net::network::NETWORK_CONFIG.lock();
                history.push(alloc::format!("  Net: online  IP: {}/{}", cfg.ip.address(), cfg.ip.prefix_len()));
                if let Some(gw) = cfg.gateway { history.push(alloc::format!("  Gateway: {}", gw)); }
            } else {
                history.push(String::from("  Net: offline (no NIC, or DHCP pending)"));
            }
            // Mesh status
            let mesh = crate::net::distributed::NODE_MESH.lock();
            history.push(alloc::format!("  Mesh: {} peer(s)", mesh.peer_count()));
            history.push(alloc::format!("  Local ID: {}", mesh.local_id.to_hex()));
            // Policy mode
            let mode = crate::security::policy::POLICY.lock().get_mode();
            history.push(alloc::format!("  Policy: {:?}", mode));
            // Process list
            let pm = crate::sched::process::PROCESSOR.lock();
            history.push(alloc::format!("  Processes: {}", pm.processes.len()));
            for p in &pm.processes {
                let caps = p.capabilities.lock().effective;
                history.push(alloc::format!("    PID {} {} caps={:#x}", p.pid, p.name, caps));
            }
        }
        "PING" => {
            if parts.len() < 2 {
                history.push(String::from("Usage: PING [ip]"));
                history.push(String::from("  Sends a test announcement to the given IP."));
                return;
            }
            let target_str = parts[1];
            let octets: Vec<u8> = target_str.split('.').filter_map(|s| s.parse().ok()).collect();
            if octets.len() != 4 {
                history.push(String::from("Error: invalid IP address"));
                return;
            }
            let target_ip = smoltcp::wire::Ipv4Address::new(octets[0], octets[1], octets[2], octets[3]);
            if !crate::net::network::is_ready() {
                history.push(String::from("Error: network not ready"));
                return;
            }
            // Send a test announcement to the target
            if let Some(ref mut stack) = *crate::net::network::NETWORK.lock() {
                if let Ok(handle) = stack.open_udp(0) {
                    let _ = stack.udp_bind(handle, 0);
                    let (local_id, mesh_size) = {
                        let mesh = crate::net::distributed::NODE_MESH.lock();
                        (mesh.local_id, mesh.local_mesh_size())
                    };
                    let payload = crate::net::distributed::encode_announcement(
                        &local_id,
                        crate::net::distributed::NodeType::Controller,
                        0,
                        "PING",
                        mesh_size,
                    );
                    let msg = crate::net::distributed::encode_message(
                        crate::net::distributed::MessageType::NodeAnnouncement,
                        &payload,
                    );
                    let dst = smoltcp::wire::IpEndpoint::new(
                        smoltcp::wire::IpAddress::Ipv4(target_ip),
                        crate::net::distributed::DISCOVERY_PORT,
                    );
                    match stack.udp_send(handle, &msg, dst) {
                        Ok(()) => history.push(alloc::format!("  PING sent to {}:{}", target_ip, crate::net::distributed::DISCOVERY_PORT)),
                        Err(e) => history.push(alloc::format!("  PING failed: {:?}", e)),
                    }
                    stack.close_socket(handle);
                } else {
                    history.push(String::from("Error: could not open UDP socket"));
                }
            } else {
                history.push(String::from("Error: network stack not available"));
            }
        }
        "EXEC" => {
            // EXEC <node_id_or_alias> <command> [args...]
            if parts.len() < 3 {
                history.push(String::from("Usage: EXEC [node_id_or_alias] [command] [args...]"));
                history.push(String::from("  Runs COMMAND on the remote node's own shell and prints its output."));
                history.push(String::from("  NODE_ID_OR_ALIAS can be the full hex ID or a short alias like peer1 — see PEERS."));
                return;
            }
            let node_id = match crate::net::distributed::NODE_MESH.lock().resolve_target(parts[1]) {
                Some(id) => id,
                None => { history.push(String::from("Error: unknown node (expected a hex ID or peerN alias, see PEERS)")); return; }
            };
            let command = String::from(typed[2]);
            let args = if typed.len() > 3 { typed[3..].join(" ") } else { String::new() };
            let task = crate::net::distributed::RemoteTask::new(&command, &args);
            history.push(alloc::format!("  Sending to {}: {} {}", node_id.to_hex(), command, args));
            match crate::net::distributed::remote_exec(&node_id, task) {
                Ok(stdout) => {
                    match core::str::from_utf8(&stdout) {
                        Ok(s) => { for line in s.lines() { history.push(alloc::format!("  {}", line)); } }
                        Err(_) => history.push(alloc::format!("  [{} bytes, not valid UTF-8]", stdout.len())),
                    }
                }
                Err(e) => history.push(alloc::format!("Error: {}", e.describe())),
            }
        }
        "DFSGET" => {
            // DFSGET <node_id_or_alias> <remote_path> [local_path]
            if parts.len() < 3 {
                history.push(String::from("Usage: DFSGET [node_id_or_alias] [remote_path] [local_path]"));
                history.push(String::from("  Reads REMOTE_PATH from the given node's shared folder (/mesh there: /notes.txt is its /mesh/notes.txt)."));
                history.push(String::from("  Prints it if LOCAL_PATH is omitted."));
                history.push(String::from("  NODE_ID_OR_ALIAS can be the full hex ID or a short alias like peer1 — see PEERS."));
                return;
            }
            let node_id = match crate::net::distributed::NODE_MESH.lock().resolve_target(parts[1]) {
                Some(id) => id,
                None => { history.push(String::from("Error: unknown node (expected a hex ID or peerN alias, see PEERS)")); return; }
            };
            let net_path = alloc::format!("/net/{}/{}", node_id.to_hex(), typed[2].trim_start_matches('/'));
            match crate::net::distributed::DistributedFs::read_file(&net_path) {
                Ok(data) => {
                    if parts.len() > 3 {
                        let local_path = normalize_path(typed[3]);
                        if !may(&local_path, Op::Write, history) { return; }
                        crate::security::access::note_created(crate::security::access::session_uid(), &local_path);
                        match VFS.write_file(&local_path, &data) {
                            Ok(()) => history.push(alloc::format!("  Wrote {} bytes to {}", data.len(), local_path)),
                            Err(e) => history.push(alloc::format!("Error writing local file: {:?}", e)),
                        }
                    } else {
                        match core::str::from_utf8(&data) {
                            Ok(s) => { for line in s.lines() { history.push(alloc::format!("  {}", line)); } }
                            Err(_) => history.push(alloc::format!("  [{} bytes, not valid UTF-8 — give a LOCAL_PATH to save it instead]", data.len())),
                        }
                    }
                }
                Err(e) => history.push(alloc::format!("Error: {}", e.describe())),
            }
        }
        "DFSPUT" => {
            // DFSPUT <local_path> <node_id_hex> <remote_path>
            if parts.len() < 4 {
                history.push(String::from("Usage: DFSPUT [local_path] [node_id_or_alias] [remote_path]"));
                history.push(String::from("  Uploads LOCAL_PATH to REMOTE_PATH in the given node's shared folder (/mesh there)."));
                history.push(String::from("  NODE_ID_OR_ALIAS can be the full hex ID or a short alias like peer1 — see PEERS."));
                return;
            }
            let local_path = normalize_path(typed[1]);
            let node_id = match crate::net::distributed::NODE_MESH.lock().resolve_target(parts[2]) {
                Some(id) => id,
                None => { history.push(String::from("Error: unknown node (expected a hex ID or peerN alias, see PEERS)")); return; }
            };
            if !may(&local_path, Op::Read, history) { return; }
            let data = match VFS.read_file(&local_path) {
                Ok(d) => d,
                Err(e) => { history.push(alloc::format!("Error reading local file: {:?}", e)); return; }
            };
            let net_path = alloc::format!("/net/{}/{}", node_id.to_hex(), typed[3].trim_start_matches('/'));
            match crate::net::distributed::DistributedFs::write_file(&net_path, &data) {
                Ok(()) => history.push(alloc::format!("  Sent {} bytes to {}", data.len(), net_path)),
                Err(e) => history.push(alloc::format!("Error: {}", e.describe())),
            }
        }
        "MODE" => {
            let sub = parts.get(1).copied().unwrap_or("STATUS");
            match sub {
                "SECURITY" => {
                    crate::security::policy::POLICY.lock().set_mode(crate::security::policy::PolicyMode::Security);
                    crate::security::access::seclog("switched to Security Mode");
                    history.push(String::from("Switched to SECURITY mode."));
                }
                "PERFORMANCE" => {
                    // Relaxes protections: needs policy.switch. (SECURITY
                    // only tightens them, so anyone may switch back.)
                    match crate::security::users::authorize(crate::security::users::Action::EnterPerformanceMode) {
                        Ok(()) => {
                            crate::security::policy::POLICY.lock().set_mode(crate::security::policy::PolicyMode::Performance);
                            crate::security::access::seclog("switched to Performance Mode");
                            history.push(String::from("Switched to PERFORMANCE mode."));
                        }
                        Err(e) => history.push(alloc::format!("mode: {}", e)),
                    }
                }
                "APP" => mode_app_command(&parts, history),
                "DONE" => {
                    // The follow-or-stay popup's Done (gui::mode_dialog).
                    let lines = crate::native::mode::finish_popup();
                    if lines.is_empty() {
                        history.push(String::from("  No mode choice is waiting."));
                    }
                    for l in lines {
                        history.push(alloc::format!("  {}", l));
                    }
                }
                _ => mode_status(history),
            }
        }
        "FIREWALL" => firewall_command(&parts, &typed, history),
        "WIFI" => {
            // The Wi-Fi card: Intel 7265 (iwlwifi.rs) or Qualcomm QCA9377 (ath10k.rs).
            history.extend(crate::drivers::net::iwlwifi::command(&typed[1..]));
        }
        "DMESG" => {
            // The kernel log, for machines with no serial port (klog.rs):
            // the last 30 lines, or those containing the text given.
            // DMESG SAVE <path>: all of it to a file, to take off the machine.
            if parts.get(1).copied() == Some("SAVE") {
                let path = typed.get(2).map(|p| normalize_path(p)).unwrap_or_else(|| String::from("/dmesg.txt"));
                if !may(&path, Op::Write, history) { return; }
                let text = crate::sys::klog::text();
                let fresh = VFS.stat(&path).is_none();
                let saved = VFS.write_file(&path, text.as_bytes());
                if fresh && saved.is_ok() {
                    crate::security::access::note_created(crate::security::access::session_uid(), &path);
                }
                match saved {
                    Ok(()) => history.push(alloc::format!("DMESG: {} bytes saved to {}", text.len(), path)),
                    Err(e) => history.push(alloc::format!("DMESG SAVE: {:?}", e)),
                }
            } else {
                let filter = typed[1..].join(" ");
                let lines = crate::sys::klog::lines(&filter, 30);
                if lines.is_empty() {
                    history.push(alloc::format!("DMESG: nothing containing '{}'", filter));
                }
                for l in lines {
                    history.push(l.chars().take(110).collect());
                }
            }
        }
        // A laptop's battery, charger, lid and embedded controller (acpi.rs).
        "BATTERY" => history.extend(crate::sys::acpi::report()),
        // Every temperature VEILOS can read; SAVE: with the firmware's
        // tables, to look at elsewhere (cooling.rs).
        "TEMPS" => {
            let lines = if parts.get(1).copied() == Some("SAVE") { crate::sys::cooling::save() } else { crate::sys::cooling::report() };
            history.extend(lines.iter().map(|l| alloc::format!("  {}", l.chars().take(110).collect::<String>())));
        }
        "BRIGHTNESS" => {
            if let Some(v) = parts.get(1) {
                match v.trim_end_matches('%').parse::<i32>() {
                    Ok(v) if (5..=100).contains(&v) => crate::gui::desktop::BRIGHTNESS.store(v, core::sync::atomic::Ordering::Relaxed),
                    _ => {
                        history.push(String::from("Usage: BRIGHTNESS [5-100]"));
                        return;
                    }
                }
            }
            history.push(crate::gfx::backlight::describe());
        }
        "SLEEP" | "SUSPEND" => {
            // ACPI S3 (sleep.rs): the power button wakes the PC, and what
            // hal/wake.rs lets.
            // SLEEP STATUS says whether it can, and how the last went.
            if parts.get(1).copied() == Some("STATUS") {
                history.push(crate::sys::sleep::summary());
                history.push(crate::sys::sleep::wake_input_line());
                history.extend(crate::sys::sleeptest::lines());
            } else if parts.get(1).copied() == Some("TEST") {
                // What wakes the PC when it shouldn't (sleeptest.rs).
                history.push(crate::sys::sleeptest::start(parts.get(2).copied() == Some("ALL")));
            } else if parts.get(1).copied() == Some("INPUT") {
                // Which USB input devices wake it (hal/wake.rs).
                use crate::hal::wake::Input;
                let which = match parts.get(2).copied() {
                    None => {
                        history.push(crate::sys::sleep::wake_input_line());
                        return;
                    }
                    Some("ON" | "ALL") => Input::All,
                    Some("KEYBOARD") => Input::Keyboards,
                    Some("OFF") => Input::Off,
                    Some(_) => {
                        history.push(String::from("Usage: SLEEP INPUT [ON|KEYBOARD|OFF] (what wakes this PC from sleep, besides the power button and the mesh)"));
                        return;
                    }
                };
                if crate::net::mesh_pair::may_manage().is_err() {
                    history.push(String::from("Error: only an administrator signed in at this PC can change that"));
                    return;
                }
                crate::net::mesh_config::set_wake_input(which);
                history.push(crate::sys::sleep::wake_input_line());
            } else {
                let anyway = parts.get(1).copied() == Some("ANYWAY");
                match if anyway { crate::sys::sleep::suspend_anyway() } else { crate::sys::sleep::suspend() } {
                    Ok(text) => {
                        for l in text.lines() {
                            history.push(l.chars().take(110).collect());
                        }
                    }
                    Err(e) => history.push(alloc::format!("Can't sleep: {}", e)),
                }
            }
        }
        // Failed starts, safe mode, drivers turned off (sys/recovery).
        "RECOVERY" => crate::sys::recovery::terminal(&typed[1..], history),
        "REBOOT" | "RESTART" => {
            // Saves like power-off, then resets (power.rs). A method name
            // tries only that one, then the triple fault.
            let method = match parts.get(1).copied() {
                None => Some(crate::sys::power::Method::Any),
                Some("ACPI") => Some(crate::sys::power::Method::Acpi),
                Some("CF9") => Some(crate::sys::power::Method::Cf9),
                Some("KBD") => Some(crate::sys::power::Method::Kbd),
                Some("TRIPLE") => Some(crate::sys::power::Method::Triple),
                Some(_) => None,
            };
            match method {
                // A plain REBOOT asks programs first, as Restart does; one
                // naming a method is for checking that reset, and doesn't.
                Some(crate::sys::power::Method::Any) => {
                    crate::gui::session_end::request(crate::gui::session_end::Action::Restart);
                }
                Some(m) => crate::sys::power::reboot(m),
                None => history.push(String::from("Usage: REBOOT [ACPI|CF9|KBD|TRIPLE]")),
            }
        }
        "CRASH" => {
            // CRASH TEST: stop the system on purpose, to see the crash screen
            // and the saved log (crash.rs). Administrators only.
            let admin = users::authorize(Action::AdminTask).is_ok();
            match parts.get(1).copied() {
                Some("TEST") if admin => panic!("CRASH TEST typed in the terminal"),
                Some("TEST") => history.push(String::from("CRASH TEST: administrators only")),
                // CRASH HANG: hold CPU 0 at DISPATCH_LEVEL for good, as a
                // driver waiting on its device can: the hang watchdog
                // (sys/watchdog.rs) should keep the shared clock going and,
                // after 20 s, stop it with the crash screen.
                Some("HANG") if admin && crate::arch::smp::cpu_index() != 0 => {
                    history.push(String::from("CRASH HANG: the terminal isn't on CPU 0 here"));
                }
                Some("HANG") if admin => {
                    crate::serial_println!("[WATCHDOG TEST] holding CPU 0 at DISPATCH_LEVEL");
                    let clock = || unsafe { core::ptr::read_volatile((crate::nt::kusd::KERNEL_ADDRESS + 8) as *const u32) } as u64;
                    let old = crate::nt::ntos::ke::irql();
                    crate::nt::ntos::ke::set_irql(2);
                    let t0 = clock();
                    let s0 = crate::arch::time::now_ms();
                    let mut told = false;
                    loop {
                        // The shared clock's low part, 100 ns units: a second on.
                        if !told && clock().wrapping_sub(t0) & 0xFFFF_FFFF >= 10_000_000 {
                            told = true;
                            crate::serial_println!(
                                "[WATCHDOG TEST] the shared clock kept going: 1 s on it in {} ms with CPU 0 held off",
                                crate::arch::time::now_ms() - s0
                            );
                        }
                        core::hint::spin_loop();
                        if crate::sys::crash::stopping() {
                            break;
                        }
                    }
                    crate::nt::ntos::ke::set_irql(old);
                }
                Some("HANG") => history.push(String::from("CRASH HANG: administrators only")),
                // CRASH BUSY [DRIVER | DEAF]: keep CPU 0 for 70 s at PASSIVE_LEVEL
                // without giving the desktop a turn, as a driver polling its
                // device can. The watchdog samples it from 20 s on; counted
                // as a driver (DRIVER), it stops it at 60 s; ignoring the
                // watchdog's NMIs (DEAF), CPU 1 stops the system itself.
                Some("BUSY") if admin && crate::arch::smp::cpu_index() != 0 => {
                    history.push(String::from("CRASH BUSY: the terminal isn't on CPU 0 here"));
                }
                Some("BUSY") if admin => {
                    let as_driver = parts.get(2).copied() == Some("DRIVER");
                    let deaf = parts.get(2).copied() == Some("DEAF");
                    crate::sys::watchdog::TEST_AS_DRIVER.store(as_driver, core::sync::atomic::Ordering::Relaxed);
                    crate::sys::watchdog::TEST_DEAF.store(deaf, core::sync::atomic::Ordering::Relaxed);
                    crate::serial_println!("[WATCHDOG TEST] keeping CPU 0 for 70 s{}", if as_driver { ", as a driver" } else if deaf { ", deaf to NMIs" } else { "" });
                    let end = crate::arch::time::now_ms() + 70_000;
                    while crate::arch::time::now_ms() < end {
                        core::hint::spin_loop();
                    }
                    crate::sys::watchdog::TEST_AS_DRIVER.store(false, core::sync::atomic::Ordering::Relaxed);
                    crate::sys::watchdog::TEST_DEAF.store(false, core::sync::atomic::Ordering::Relaxed);
                    crate::serial_println!("[WATCHDOG TEST] CPU 0 given back");
                }
                Some("BUSY") => history.push(String::from("CRASH BUSY: administrators only")),
                _ => history.push(String::from("Usage: CRASH TEST | HANG | BUSY [DRIVER|DEAF]   (stops the system: the crash screen and log)")),
            }
        }
        "SYSPROF" => {
            // Time per NT service (sysprof.rs), dumped to the serial log.
            match parts.get(1).copied() {
                Some("START") => { crate::nt::sysprof::start(); history.push(String::from("SYSPROF: on")); }
                Some("STOP") => { crate::nt::sysprof::stop(); history.push(String::from("SYSPROF: off")); }
                Some("DUMP") => { crate::nt::sysprof::dump(); history.push(String::from("SYSPROF: written to the serial log")); }
                _ => history.push(String::from("Usage: SYSPROF START | STOP | DUMP")),
            }
        }
        "SAMPLE" => {
            match parts.get(1).map(|s| s.to_uppercase()).as_deref() {
                Some("START") => {
                    crate::sys::sampler::start();
                    history.push(String::from("SAMPLE: recording (1 sample/ms, ring holds 16 s). Do the slow thing, then SAMPLE STOP."));
                }
                Some("STOP") => {
                    crate::sys::sampler::stop();
                    history.push(alloc::format!("SAMPLE: stopped, {} samples. Run SAMPLE DUMP.", crate::sys::sampler::total()));
                }
                Some("DUMP") => {
                    crate::sys::sampler::dump();
                    history.push(String::from("SAMPLE: histogram written to the serial log."));
                }
                _ => history.push(String::from("Usage: SAMPLE START | STOP | DUMP")),
            }
        }

        "OPEN" => {
            if parts.len() < 2 { history.push(String::from("Usage: OPEN [TERMINAL|EXPLORER|LAUNCHER|/path/to/file]")); return; }
            match parts[1] {
                "TERMINAL" => {
                    crate::userland::apps::open_terminal(80, 80, 550, 380, 0);
                    history.push(String::from("Opened a Terminal"));
                }
                "EXPLORER" => {
                    crate::userland::apps::open_file_manager(50, 60, 480, 360, 0);
                    history.push(String::from("Opened a File Manager"));
                }
                "LAUNCHER" => {
                    crate::userland::apps::open_app_launcher(180, 50, 440, 380, 0);
                    history.push(String::from("Opened the App Launcher"));
                }
                // A file, as double-clicking it does.
                p if p.starts_with('/') => {
                    let path = normalize_path(typed[1]);
                    if !may(&path, Op::Read, history) { return; }
                    let name = String::from(path.rsplit('/').next().unwrap_or(&path));
                    crate::userland::apps::open_file_absolute(&path, &name);
                }
                _ => {
                    history.push(alloc::string::String::from("Error: no app called ") + typed[1]);
                    history.push(String::from("  Apps: TERMINAL  EXPLORER  LAUNCHER"));
                }
            }
        }
        // =====================================================================
        // -----| Mesh Offload Commands |-----
        // =====================================================================

        // THREADS — list all active worker threads with offload eligibility
        "THREADS" => {
            let mgr = crate::sched::process::THREAD_MANAGER.lock();
            let count = mgr.thread_count();
            history.push(alloc::format!("  {} worker thread(s) registered:", count));
            if count == 0 {
                history.push(String::from("  (no worker threads)"));
            } else {
                history.push(String::from(
                    "  TID    PID    NAME                             SUB      ELIGIBLE           STATE"
                ));
                history.push(String::from(
                    "  -----  -----  ------------------------------   -------  -----------------  ---------"
                ));
                // Iterate all known PIDs so we catch threads for every process,
                // including pid 0 (kernel) and any user processes.
                let pids: alloc::vec::Vec<u32> = {
                    crate::sched::process::PROCESSOR.lock()
                        .processes.iter()
                        .map(|p| p.pid)
                        .collect()
                };
                let mut printed = false;
                for pid in &pids {
                    for t in mgr.threads_for_pid(*pid) {
                        printed = true;
                        let sub_label = match t.subsystem {
                            crate::sched::process::ThreadSubsystem::Native => "Native ",
                            crate::sched::process::ThreadSubsystem::Win32  => "Win32  ",
                        };
                        let elig_label = if !t.offload_eligible {
                            "no (flagged off)"
                        } else if t.subsystem == crate::sched::process::ThreadSubsystem::Win32 {
                            if t.is_offload_candidate() {
                                "yes (best-effort)"
                            } else {
                                "no  (shared-mem)"
                            }
                        } else {
                            "yes"
                        };
                        history.push(alloc::format!(
                            "  {:<6} {:<6} {:<32} {}  {:<18} {:?}",
                            t.thread_id, t.owner_pid,
                            t.name_str(), sub_label, elig_label, t.state
                        ));
                    }
                }
                if !printed {
                    history.push(String::from("  (no worker threads for any live process)"));
                }
            }
        }

        // BROKER STATUS — show all in-flight offload jobs
        "BROKER" => {
            let sub = parts.get(1).copied().unwrap_or("STATUS");
            if sub == "STATUS" {
                history.push(String::from("  [Offload broker status]"));
                let broker = crate::sched::scheduler::OFFLOAD_BROKER.lock();
                for line in broker.status_lines() {
                    history.push(line);
                }
                history.push(alloc::format!(
                    "  Policy: {:?}",
                    crate::sched::scheduler::OffloadBroker::read_policy()
                ));
            } else {
                history.push(String::from("Usage: BROKER STATUS"));
            }
        }

        // CHECKPOINT LIST — list checkpoint files on this node
        "CHECKPOINT" => {
            let sub = parts.get(1).copied().unwrap_or("LIST");
            if sub == "LIST" {
                history.push(String::from("  [CHECKPOINTS on local node]"));
                for line in crate::net::checkpoint::CheckpointManager::list_all() {
                    history.push(line);
                }
            } else {
                history.push(String::from("Usage: CHECKPOINT LIST"));
            }
        }

        // MESH_OFFLOAD_APPROVE <job_id_hex> — approve a pending ask-mode offload
        "MESH_OFFLOAD_APPROVE" => {
            if parts.len() < 2 {
                history.push(String::from("Usage: MESH_OFFLOAD_APPROVE <job_id_hex>"));
                return;
            }
            let id_str = parts[1].trim_start_matches("0x").trim_start_matches("0X");
            match u64::from_str_radix(id_str, 16) {
                Ok(job_id) => {
                    crate::sched::scheduler::OFFLOAD_BROKER.lock().approve(job_id);
                    history.push(alloc::format!("  Approved offload job {:#x}", job_id));
                }
                Err(_) => history.push(String::from("Error: invalid job_id (expected hex)")),
            }
        }

        // MESH_OFFLOAD_DENY <job_id_hex> — deny a pending ask-mode offload
        "MESH_OFFLOAD_DENY" => {
            if parts.len() < 2 {
                history.push(String::from("Usage: MESH_OFFLOAD_DENY <job_id_hex>"));
                return;
            }
            let id_str = parts[1].trim_start_matches("0x").trim_start_matches("0X");
            match u64::from_str_radix(id_str, 16) {
                Ok(job_id) => {
                    crate::sched::scheduler::OFFLOAD_BROKER.lock().deny(job_id);
                    history.push(alloc::format!("  Denied offload job {:#x}", job_id));
                }
                Err(_) => history.push(String::from("Error: invalid job_id (expected hex)")),
            }
        }

        // OFFLOAD <peer_alias_or_hex> <command…>
        // Manually offload a command to a specific peer — useful for testing
        // the full pipeline from the terminal without writing an app.
        "OFFLOAD" => {
            if parts.len() < 3 {
                history.push(String::from("Usage: OFFLOAD <peer> <command> [args…]"));
                history.push(String::from("  peer: hex NodeId or peer1/peer2 alias (see PEERS)"));
                return;
            }
            let target_str = parts[1];
            let cmd_str: alloc::string::String = typed[2..].join(" ");

            let node_id = crate::net::distributed::NODE_MESH.lock().resolve_target(target_str);
            match node_id {
                None => {
                    history.push(alloc::format!("Error: unknown peer '{}'", target_str));
                }
                Some(nid) => {
                    let job_id = crate::net::task_capsule::alloc_job_id();
                    let capsule = crate::net::task_capsule::TaskCapsule::new(
                        job_id,
                        0, 0, 0, true,
                        cmd_str.into_bytes(),
                        alloc::vec::Vec::new(),
                        30_000,
                        crate::net::distributed::CAP_EXEC as u64,
                    );
                    history.push(alloc::format!(
                        "  Offloading job={:#x} to {}…", job_id, nid.to_hex()
                    ));
                    match crate::net::distributed::remote_exec_capsule(&nid, &capsule) {
                        Ok(result) => {
                            history.push(alloc::format!(
                                "  Result: success={}", result.success
                            ));
                            if let Ok(s) = core::str::from_utf8(&result.output_data) {
                                for line in s.lines() {
                                    history.push(alloc::format!("  | {}", line));
                                }
                            }
                            if let Some(ref err) = result.error_msg {
                                history.push(alloc::format!("  Error: {}", err));
                            }
                        }
                        Err(e) => {
                            history.push(alloc::format!("  Failed: {:?}", e));
                        }
                    }
                }
            }
        }

        // CAPSULE TEST — round-trip a test capsule through serialise/deserialise
        "CAPSULE" => {
            let sub = parts.get(1).copied().unwrap_or("TEST");
            if sub == "TEST" {
                let job_id = crate::net::task_capsule::alloc_job_id();
                let capsule = crate::net::task_capsule::TaskCapsule::new(
                    job_id,
                    42,   // owner_pid
                    7,    // thread_id
                    3,    // step_index
                    true, // is_native
                    b"ECHO HELLO FROM CAPSULE TEST".to_vec(),
                    alloc::vec![
                        alloc::string::String::from("/net/aabbccdd/data/asset.bin"),
                    ],
                    15_000,
                    crate::net::distributed::CAP_EXEC as u64
                        | crate::net::distributed::CAP_GPU as u64,
                );
                let bytes = capsule.serialise();
                history.push(alloc::format!("  Serialised: {} bytes", bytes.len()));
                match crate::net::task_capsule::TaskCapsule::deserialise(&bytes) {
                    Some(c) => {
                        history.push(String::from("  Deserialise: OK"));
                        history.push(alloc::format!("  {}", c.describe()));
                        if c.job_id    == job_id
                            && c.owner_pid  == 42
                            && c.thread_id  == 7
                            && c.step_index == 3
                            && c.is_native
                            && c.asset_paths.len() == 1
                        {
                            history.push(String::from("  All fields verified OK"));
                        } else {
                            history.push(String::from("  WARNING: field mismatch"));
                        }
                    }
                    None => history.push(String::from("  Deserialise: FAILED")),
                }
            } else {
                history.push(String::from("Usage: CAPSULE TEST"));
            }
        }
        // -----| VSH shell |-----
        "SHELL" => {
            match parts.get(1).map(|s| s.to_uppercase()).as_deref() {
                Some("ON") => {
                    let path = typed.get(2).copied().unwrap_or(crate::vsh::shell::DEFAULT_PATH);
                    match crate::vsh::shell::start(path) {
                        Ok(m) => history.push(m),
                        Err(e) => history.push(alloc::format!("SHELL: {}", e)),
                    }
                }
                Some("RELOAD") => match crate::vsh::shell::reload() {
                    Ok(m) => history.push(m),
                    Err(e) => history.push(alloc::format!("SHELL: {}", e)),
                },
                Some("OFF") => {
                    crate::vsh::shell::stop();
                    history.push(String::from("SHELL: off (the built-in panel keeps working)"));
                }
                _ => {
                    history.push(crate::vsh::shell::status());
                    history.push(String::from("Usage: SHELL ON [path] | RELOAD | OFF"));
                }
            }
        }

        _ => { history.push(String::from("Unknown command: ") + typed[0] + "  (type HELP)"); }
    }
    
}

/// A long message (the installer's) as indented lines that fit the
/// terminal window, broken between words.
fn wrap_lines(text: &str) -> Vec<String> {
    const WIDTH: usize = 56;
    let mut out = Vec::new();
    let mut line = String::from(" ");
    for word in text.split_whitespace() {
        if line.len() > 1 && line.len() + 1 + word.len() > WIDTH {
            out.push(core::mem::replace(&mut line, String::from(" ")));
        }
        line.push(' ');
        line.push_str(word);
    }
    if line.len() > 1 {
        out.push(line);
    }
    out
}
