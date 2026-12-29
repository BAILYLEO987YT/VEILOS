//! AppSearch: looking for what's already on the PC.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::expr::version;
use crate::products;
use crate::session::*;
use crate::win::{self, Key, HKCR, HKCU, HKLM, HKU};

pub fn app_search(s: &Session) -> Result<(), Fail> {
    for r in s.db.rows("AppSearch") {
        // (Later rows for the same property count only if they find something.)
        if let Some(v) = find(s, &r.text("Signature_"), 0) {
            s.log(&alloc::format!("{} was found: {v}", r.text("Property")));
            s.set(&r.text("Property"), &v);
        }
    }
    Ok(())
}

pub fn ccp_search(s: &Session) -> Result<(), Fail> {
    if s.db.rows("CCPSearch").any(|r| find(s, &r.text("Signature_"), 0).is_some()) {
        s.set("CCP_Success", "1");
    }
    Ok(())
}

fn find(s: &Session, signature: &str, depth: usize) -> Option<String> {
    if depth > 16 {
        return None;
    }
    registry(s, signature).or_else(|| component(s, signature)).or_else(|| ini(s, signature)).or_else(|| folders(s, signature, depth))
}

/// A path that was found, by what's looked for: 0 a folder, 1 a file.
fn path(s: &Session, signature: &str, kind: i32, found: &str) -> Option<String> {
    let found = found.trim_matches('"');
    if kind == 0 {
        let f = slashed(found.to_string());
        return win::is_folder(&f).then_some(f);
    }
    // With a file to look for, it's in that folder.
    if s.db.find("Signature", "Signature", signature).is_some() {
        let folder = if win::is_folder(found) { slashed(found.to_string()) } else { found[..found.rfind('\\')? + 1].to_string() };
        return file(s, signature, &folder);
    }
    win::is_file(found).then(|| found.to_string())
}

/// The file a Signature row describes, in `folder`.
fn file(s: &Session, signature: &str, folder: &str) -> Option<String> {
    let r = s.db.find("Signature", "Signature", signature)?;
    let p = alloc::format!("{folder}{}", long(&r.text("FileName")));
    if !win::is_file(&p) {
        return None;
    }
    let (min, max) = (r.text("MinVersion"), r.text("MaxVersion"));
    if !min.is_empty() || !max.is_empty() {
        let v = version(&win::file_version(&p)?);
        if !min.is_empty() && v < version(&min) || !max.is_empty() && v > version(&max) {
            return None;
        }
    }
    Some(p)
}

fn registry(s: &Session, signature: &str) -> Option<String> {
    s.db.rows("RegLocator").filter(|r| r.is("Signature_", signature)).find_map(|r| {
        let kind = r.some_int("Type").unwrap_or(1);
        let root = match r.int("Root") { 0 => HKCR, 1 => HKCU, 2 => HKLM, _ => HKU };
        let key = Key { root, path: s.format(&r.text("Key")), bits32: kind & 16 == 0 && win::runs_x86() };
        let (what, data) = key.get(&s.format(&r.text("Name")))?;
        let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let text = win::text(&units);
        let number = || data.get(..4).map_or(0, |b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        match kind & 0xF {
            2 => Some(match what {
                win::SZ if text.starts_with('#') => alloc::format!("#{text}"),
                win::SZ => text,
                win::EXPAND_SZ => alloc::format!("#%{text}"),
                win::DWORD => alloc::format!("#{}", number()),
                win::MULTI_SZ => String::from_utf16_lossy(&units).trim_end_matches('\0').replace('\0', "[~]"),
                _ => data.iter().fold(String::from("#x"), |t, b| t + &alloc::format!("{b:02X}")),
            }),
            kind => path(s, signature, kind, &if what == win::EXPAND_SZ { win::expand(&text) } else { text }),
        }
    })
}

fn component(s: &Session, signature: &str) -> Option<String> {
    s.db.rows("CompLocator").filter(|r| r.is("Signature_", signature)).find_map(|r| {
        let found = products::component_path(&r.text("ComponentId"), None)?;
        let kind = r.some_int("Type").unwrap_or(1);
        // (A folder, for a component that's known by a file.)
        let found = if kind == 0 && win::is_file(&found) { found[..found.rfind('\\')? + 1].to_string() } else { found };
        path(s, signature, kind, &found)
    })
}

fn ini(s: &Session, signature: &str) -> Option<String> {
    s.db.rows("IniLocator").filter(|r| r.is("Signature_", signature)).find_map(|r| {
        let file = win::windows() + long(&r.text("FileName"));
        let v = win::read_ini(&file, &r.text("Section"), &r.text("Key"));
        let v = match r.int("Field") { 0 => v, n => v.split(',').nth(n as usize - 1)?.trim().to_string() };
        if v.is_empty() {
            return None;
        }
        match r.some_int("Type").unwrap_or(1) { 2 => Some(v), kind => path(s, signature, kind, &v) }
    })
}

fn folders(s: &Session, signature: &str, depth: usize) -> Option<String> {
    s.db.rows("DrLocator").filter(|r| r.is("Signature_", signature)).find_map(|r| {
        let parent = r.text("Parent");
        let below = s.format(&r.text("Path"));
        let from = if parent.is_empty() {
            if below.is_empty() { "C:\\".to_string() } else if below.contains(':') { slashed(below) } else { alloc::format!("C:\\{}", slashed(below)) }
        } else {
            let p = find(s, &parent, depth + 1)?;
            let p = if win::is_file(&p) { p[..p.rfind('\\')? + 1].to_string() } else { slashed(p) };
            p + &slashed(below)
        };
        let is_file = s.db.find("Signature", "Signature", signature).is_some();
        let mut look = alloc::vec![(from, r.int("Depth"))];
        while let Some((f, deeper)) = look.pop() {
            if !win::is_folder(&f) {
                continue;
            }
            if !is_file {
                return Some(f);
            }
            if let Some(p) = file(s, signature, &f) {
                return Some(p);
            }
            if deeper > 0 {
                look.extend(win::list(&f, "*").into_iter().filter(|e| e.1).map(|e| (alloc::format!("{f}{}\\", e.0), deeper - 1)));
            }
        }
        None
    })
}
