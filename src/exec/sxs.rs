// =============================================================================
// VEILOS: private side-by-side assemblies (WIN32_DESIGN.md)
// =============================================================================
//
// A program's manifest can name an "assembly" it needs: a manifest of its own
// in the program's folder that lists DLLs. Those are found where that manifest
// is. Chrome, Edge and Brave are installed so: chrome.exe wants an assembly
// named after its version, 159.0.8143.52\159.0.8143.52.manifest lists
// chrome_elf.dll, and that is in the same folder.
//
// As Windows looks for one named N: N.manifest beside the program, then
// N\N.manifest, and it must say it is N, of the version asked for. Not done:
// assemblies inside DLLs, ones that need others, and languages' folders.
// Windows' own (Microsoft.Windows.Common-Controls) aren't files here, and what
// VEILOS has in /SYSTEM comes before any of these.

use alloc::string::String;
use alloc::vec::Vec;

/// The longest manifest that is read.
pub const MAX_MANIFEST: usize = 256 * 1024;
const RT_MANIFEST: u32 = 24;

/// The manifest inside a program: its first resource of that type. `dir` is
/// where its resources are, `read` gives bytes of the image.
pub fn embedded(dir: u32, read: &dyn Fn(u32, usize) -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    let u32_at = |rva: u32| read(rva, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    // Three levels: type, name, language. Each table: 16 bytes, of which the
    // last four count its entries, then (id, offset) pairs. The top bit of an
    // offset says it leads to another table.
    let mut table = dir;
    for level in 0..3 {
        let counts = u32_at(table.checked_add(12)?)?;
        let entries = (counts & 0xFFFF) + (counts >> 16);
        let first = table.checked_add(16)?;
        let mut found = None;
        for i in 0..if level == 0 { entries.min(1024) } else { entries.min(1) } {
            let at = first.checked_add(i * 8)?;
            if level != 0 || u32_at(at)? == RT_MANIFEST {
                found = Some(u32_at(at.checked_add(4)?)?);
                break;
            }
        }
        let next = found?;
        if (next >> 31 != 0) != (level < 2) {
            return None;
        }
        table = dir.checked_add(next & 0x7FFF_FFFF)?;
    }
    let (rva, size) = (u32_at(table)?, u32_at(table.checked_add(4)?)? as usize);
    if size > MAX_MANIFEST {
        return None;
    }
    read(rva, size)
}

/// Does it ask to run as an administrator (requestedExecutionLevel), or as
/// one if the user is one? Installers do.
pub fn wants_admin(text: &[u8]) -> bool {
    let has = |t: &[u8], what: &[u8]| t.windows(what.len()).position(|w| w == what);
    let Some(at) = has(text, b"requestedExecutionLevel") else { return false };
    let rest = &text[at..];
    let element = &rest[..rest.iter().position(|&b| b == b'>').unwrap_or(rest.len())];
    has(element, b"requireAdministrator").or_else(|| has(element, b"highestAvailable")).is_some()
}

/// An assembly, as a manifest names one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    pub name: String,
    pub version: String,
}

/// What a manifest says.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    /// Its own.
    pub identity: Option<Identity>,
    pub needs: Vec<Identity>,
    /// The files of its assembly.
    pub files: Vec<String>,
}

/// Can `name` be a file or a folder, and nothing else?
fn plain(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.chars().any(|c| matches!(c, '/' | '\\' | ':' | '&') || c < ' ')
}

/// The attribute `name` of the tag whose text this is.
fn attribute<'a>(mut tag: &'a str, name: &str) -> Option<&'a str> {
    loop {
        let (key, rest) = tag.split_once('=')?;
        let rest = rest.trim_start();
        let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let (value, after) = rest[1..].split_once(quote)?;
        if key.split_whitespace().last() == Some(name) {
            return Some(value);
        }
        tag = after;
    }
}

/// Read a manifest (UTF-8). Of its XML, only the few elements that matter.
pub fn parse(text: &[u8]) -> Manifest {
    let mut m = Manifest::default();
    let Ok(text) = core::str::from_utf8(text) else { return m };
    let mut rest = text;
    let mut in_dependent = false;
    while let Some(at) = rest.find('<') {
        rest = &rest[at + 1..];
        // Comments may hold tags.
        if let Some(comment) = rest.strip_prefix("!--") {
            let Some(end) = comment.find("-->") else { break };
            rest = &comment[end + 3..];
            continue;
        }
        // (A '>' may stand in a value.)
        let mut quote = None;
        let Some(end) = rest.find(|c| {
            match quote {
                Some(q) if c == q => quote = None,
                None if matches!(c, '"' | '\'') => quote = Some(c),
                None => return c == '>',
                _ => {}
            }
            false
        }) else { break };
        let tag = &rest[..end];
        rest = &rest[end + 1..];
        let (closing, tag) = tag.strip_prefix('/').map_or((false, tag), |t| (true, t));
        let name = tag.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        let tail = &tag[name.len()..];
        // Without its namespace's prefix.
        match name.rsplit(':').next().unwrap_or("") {
            "dependentAssembly" => in_dependent = !closing && !tag.ends_with('/'),
            "assemblyIdentity" if !closing => {
                let Some(name) = attribute(tail, "name").filter(|n| plain(n)) else { continue };
                let id = Identity { name: String::from(name), version: String::from(attribute(tail, "version").unwrap_or("")) };
                if in_dependent {
                    m.needs.push(id);
                } else if m.identity.is_none() {
                    m.identity = Some(id);
                }
            }
            "file" if !closing => {
                if let Some(name) = attribute(tail, "name").filter(|n| plain(n)) {
                    m.files.push(String::from(name));
                }
            }
            _ => {}
        }
    }
    m
}

/// Where the DLLs are that a program in `dir` with this manifest needs:
/// (name in lower case, path). `file` reads a manifest at a path, if there is
/// one.
pub fn private_dlls(dir: &str, program: &Manifest, file: &dyn Fn(&str) -> Option<Vec<u8>>) -> Vec<(String, String)> {
    let dir = dir.trim_end_matches('/');
    let mut dlls: Vec<(String, String)> = Vec::new();
    for need in &program.needs {
        let n = &need.name;
        if n.to_ascii_lowercase().starts_with("microsoft.windows.") {
            continue;
        }
        for home in [String::from(dir), alloc::format!("{dir}/{n}")] {
            let Some(text) = file(&alloc::format!("{home}/{n}.manifest")) else { continue };
            let m = parse(&text);
            let same = |i: &Identity| i.name.eq_ignore_ascii_case(n) && i.version == need.version;
            if m.identity.as_ref().is_some_and(same) {
                for f in m.files {
                    let key = f.to_ascii_lowercase();
                    if !dlls.iter().any(|d| d.0 == key) {
                        dlls.push((key, alloc::format!("{home}/{f}")));
                    }
                }
            }
            // The first there is, right or wrong, as on Windows.
            break;
        }
    }
    dlls
}
