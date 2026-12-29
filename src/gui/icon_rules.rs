//! Icons the user chose for their files: which files a rule is for, and what
//! it draws instead of the usual icon (file_icons). Rules are VSH, the
//! `icons` list of the File Manager's options (userland::file_prefs):
//!
//!   { match: "*.log",         icon: "script" }              by name
//!   { match: "/home/me/work", icon: "folder", color: #4CB482 }  one item
//!   { kind: "folder",         icon: "/home/me/icons/f.png" }    a whole kind
//!
//! `match` is a name with `*` and `?`, or a path when it has a `/`; one that
//! ends in `/` is for folders only. `icon` is a built-in icon's name (ICONS)
//! or a picture's path, and `color` tints a built-in one; either may be left
//! out, not both. The closest rule wins: a path before a name before a kind,
//! and of two alike, the later one.
//!
//! No kernel calls here, so it is tested on the host (tools/hosttests).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::vsh::vsh_lang::{Rgba, VValue};

/// What a file is, by its name (file_icons::kind_of).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Folder,
    /// ".." in a File Manager: the folder above.
    Up,
    Text,
    Image,
    Program,
    /// DLLs and drivers.
    Library,
    Script,
    Archive,
    Audio,
    Video,
    /// A disk or volume image.
    Disk,
    Pdf,
    Other,
}

/// Rules past this are left out (each is tried for every file drawn).
pub const MAX_RULES: usize = 200;

/// The built-in icons by the names rules use, and what people read.
pub const ICONS: &[(&str, &str, Kind)] = &[
    ("folder", "Folder", Kind::Folder),
    ("text", "Text", Kind::Text),
    ("image", "Picture", Kind::Image),
    ("program", "Program", Kind::Program),
    ("library", "Library", Kind::Library),
    ("script", "Script", Kind::Script),
    ("archive", "Archive", Kind::Archive),
    ("audio", "Audio", Kind::Audio),
    ("video", "Video", Kind::Video),
    ("disk", "Disk", Kind::Disk),
    ("pdf", "PDF", Kind::Pdf),
    ("file", "Plain file", Kind::Other),
];

pub fn kind_named(name: &str) -> Option<Kind> {
    ICONS.iter().find(|i| i.0.eq_ignore_ascii_case(name.trim())).map(|i| i.2)
}

pub fn name_of(kind: Kind) -> &'static str {
    ICONS.iter().find(|i| i.2 == kind).map_or("file", |i| i.0)
}

/// Which files a rule is for.
#[derive(Clone, PartialEq, Debug)]
pub enum What {
    Kind(Kind),
    /// A name pattern; `folders`: only folders.
    Name { pattern: String, folders: bool },
    /// One file or folder.
    Path(String),
}

/// What a rule draws.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Look {
    pub icon: Option<Icon>,
    pub color: Option<(u8, u8, u8)>,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Icon {
    Builtin(Kind),
    /// A picture's path.
    Picture(String),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Rule {
    pub what: What,
    pub look: Look,
}

/// `*` and `?` in `pattern`, whatever the case. Never more than
/// pattern x name steps, whatever the pattern.
pub fn glob(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().flat_map(char::to_lowercase).collect();
    let n: Vec<char> = name.chars().flat_map(char::to_lowercase).collect();
    let (mut i, mut j) = (0, 0);
    // Where the last `*` was, and the name's place it was tried from.
    let mut star: Option<(usize, usize)> = None;
    while j < n.len() {
        if i < p.len() && p[i] == '*' {
            star = Some((i, j));
            i += 1;
        } else if i < p.len() && (p[i] == '?' || p[i] == n[j]) {
            i += 1;
            j += 1;
        } else if let Some((s, from)) = star {
            i = s + 1;
            j = from + 1;
            star = Some((s, j));
        } else {
            return false;
        }
    }
    p[i..].iter().all(|&c| c == '*')
}

fn what_of(text: &str) -> What {
    if text.starts_with('/') {
        let path = text.trim_end_matches('/');
        return What::Path(String::from(if path.is_empty() { "/" } else { path }));
    }
    match text.strip_suffix('/') {
        Some(p) => What::Name { pattern: String::from(p), folders: true },
        None => What::Name { pattern: String::from(text), folders: false },
    }
}

/// One rule, or why it isn't one.
fn rule_of(v: &VValue) -> Result<Rule, String> {
    let VValue::Object(m) = v else {
        return Err(format!("a rule is {{ match: \"*.log\", icon: \"script\" }}, not {}", v.type_name()));
    };
    if let Some(k) = m.keys().find(|k| !matches!(k.as_str(), "match" | "kind" | "icon" | "color")) {
        return Err(format!("\"{}\" isn't part of a rule (match, kind, icon, color)", k));
    }
    let text = |key: &str| match m.get(key) {
        None | Some(VValue::None) => Ok(None),
        Some(VValue::String(s)) if !s.trim().is_empty() => Ok(Some(s.trim())),
        Some(_) => Err(format!("{} must be text", key)),
    };
    let named = |s: &str| kind_named(s).ok_or_else(|| {
        let names: Vec<&str> = ICONS.iter().map(|i| i.0).collect();
        format!("there's no \"{}\" icon (there are {}, or a picture's path)", s, names.join(", "))
    });
    let what = match (text("match")?, text("kind")?) {
        (Some(p), None) => what_of(p),
        (None, Some(k)) => What::Kind(named(k)?),
        (Some(_), Some(_)) => return Err(String::from("a rule has match or kind, not both")),
        (None, None) => return Err(String::from("a rule needs match or kind")),
    };
    let icon = match text("icon")? {
        None => None,
        Some(p) if p.starts_with('/') => Some(Icon::Picture(String::from(p))),
        Some(n) => Some(Icon::Builtin(named(n)?)),
    };
    let color = match m.get("color") {
        None | Some(VValue::None) => None,
        Some(VValue::Color(c)) => Some((c.r, c.g, c.b)),
        Some(_) => return Err(String::from("color must be a colour, like #4CB482")),
    };
    if icon.is_none() && color.is_none() {
        return Err(String::from("a rule needs icon or color"));
    }
    Ok(Rule { what, look: Look { icon, color } })
}

/// The rules in an `icons` option, and what's wrong with those left out.
pub fn parse(v: &VValue) -> (Vec<Rule>, Vec<String>) {
    let mut errors = Vec::new();
    let mut rules = Vec::new();
    match v {
        VValue::None => {}
        VValue::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                if rules.len() == MAX_RULES {
                    errors.push(format!("icons: only the first {} rules are used", MAX_RULES));
                    break;
                }
                match rule_of(item) {
                    Ok(r) => rules.push(r),
                    Err(e) => errors.push(format!("icons, rule {}: {}", i + 1, e)),
                }
            }
        }
        other => errors.push(format!("icons is a list of rules, not {}", other.type_name())),
    }
    (rules, errors)
}

/// The same rules as VSH has them, to be kept.
pub fn to_value(rules: &[Rule]) -> VValue {
    let text = |s: &str| VValue::String(String::from(s));
    VValue::Array(rules.iter().map(|r| {
        let mut m = alloc::collections::BTreeMap::new();
        match &r.what {
            What::Kind(k) => m.insert(String::from("kind"), text(name_of(*k))),
            What::Name { pattern, folders } => m.insert(String::from("match"),
                VValue::String(format!("{}{}", pattern, if *folders { "/" } else { "" }))),
            What::Path(p) => m.insert(String::from("match"), text(p)),
        };
        match &r.look.icon {
            Some(Icon::Builtin(k)) => { m.insert(String::from("icon"), text(name_of(*k))); }
            Some(Icon::Picture(p)) => { m.insert(String::from("icon"), text(p)); }
            None => {}
        }
        if let Some((r, g, b)) = r.look.color {
            m.insert(String::from("color"), VValue::Color(Rgba { r, g, b, a: 255 }));
        }
        VValue::Object(m)
    }).collect())
}

/// What the rules say `path` (`name` is its last part) looks like, if any
/// is for it.
pub fn look<'a>(rules: &'a [Rule], path: &str, name: &str, kind: Kind) -> Option<&'a Look> {
    let is_dir = kind == Kind::Folder;
    let rank = |r: &Rule| match &r.what {
        What::Path(p) => p.eq_ignore_ascii_case(path).then_some(3),
        What::Name { pattern, folders } => ((!*folders || is_dir) && glob(pattern, name)).then_some(2),
        What::Kind(k) => (*k == kind).then_some(1),
    };
    // max_by_key gives the last of equals.
    rules.iter().filter_map(|r| Some((rank(r)?, r))).max_by_key(|r| r.0).map(|r| &r.1.look)
}

/// A file or folder moved (or was renamed) from `from` to `to`: the rules
/// for it, and for what's in it, go with it. True if there were any.
pub fn moved(rules: &mut [Rule], from: &str, to: &str) -> bool {
    let mut any = false;
    for r in rules {
        let What::Path(p) = &mut r.what else { continue };
        let inside = p.get(..from.len()).is_some_and(|head| head.eq_ignore_ascii_case(from));
        if inside && matches!(p.as_bytes().get(from.len()), None | Some(b'/')) {
            *p = format!("{}{}", to, &p[from.len()..]);
            any = true;
        }
    }
    any
}

/// `look` for `what` from now on, in place of a rule for the same; None: the
/// usual icon again.
pub fn set(rules: &mut Vec<Rule>, what: What, look: Option<Look>) {
    let same = |a: &What, b: &What| match (a, b) {
        (What::Path(a), What::Path(b)) => a.eq_ignore_ascii_case(b),
        (What::Name { pattern: a, folders: f }, What::Name { pattern: b, folders: g }) => f == g && a.eq_ignore_ascii_case(b),
        _ => a == b,
    };
    rules.retain(|r| !same(&r.what, &what));
    if let Some(look) = look {
        rules.push(Rule { what, look });
    }
}
