// Driver installation from a driver package's .inf, as Windows' setup does
// it before a driver first runs: the registry values the package's install
// sections name (AddReg, DelReg), and the driver's service key
// (AddService). Display drivers read these at DriverEntry and StartDevice
// (NVIDIA's DriverEntry fails without its Parameters keys), so W4
// (WDDM_DESIGN.md) installs before loading.
//
// What is done:
// - [Manufacturer] -> models sections (with their NTamd64... decorations)
//   -> the install section for the best-matching hardware ID (the device's
//   IDs in Windows' order: most specific hardware ID first, compatible IDs
//   last).
// - [install] (decorated .NTamd64 / .NT when present): AddReg and DelReg,
//   HKR being the device's driver (software) key.
// - [install.HW]: AddReg and DelReg, HKR being the device's hardware key
//   (Enum\...\Device Parameters).
// - [install.Services]: AddService, name, flags, service section: the
//   service key's ServiceType, StartType, ErrorControl, ImagePath, Group,
//   DisplayName, Description, then the service section's AddReg with HKR
//   being the service key.
// - [Strings] (and [Strings.0409]) substitution, %13% (the package's own
//   directory, where Windows keeps it in the driver store), %10% %11% %12%.
//
// Not done: CopyFiles (the package stays where it is), Include/Needs
// (other INFs), co-installers and AddSoftware, security descriptors
// (AddReg's HKR ... ,Security sections), target OS version checks.

use alloc::{collections::BTreeMap, format, string::String, vec::Vec};
use spin::Mutex;

/// A parsed .inf: sections by upper-case name, in file order.
pub struct Inf {
    sections: BTreeMap<String, Vec<String>>,
    strings: BTreeMap<String, String>,
    /// The directory the .inf is in, for %13%.
    dir: String,
}

/// What `install_service` chose for a driver, kept so each device's
/// AddReg can be applied before its AddDevice.
struct Installed {
    service: String,
    inf: Inf,
}

static INSTALLED: Mutex<Vec<Installed>> = Mutex::new(Vec::new());

const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
const REG_MULTI_SZ: u32 = 7;
const REG_NONE: u32 = 0;

const FLG_ADDREG_BINVALUETYPE: u32 = 0x1;
const FLG_ADDREG_NOCLOBBER: u32 = 0x2;
const FLG_ADDREG_DELVAL: u32 = 0x4;
const FLG_ADDREG_APPEND: u32 = 0x8;
const FLG_ADDREG_KEYONLY: u32 = 0x10;
const FLG_ADDREG_OVERWRITEONLY: u32 = 0x20;
const FLG_ADDREG_TYPE_MULTI_SZ: u32 = 0x0001_0000;
const FLG_ADDREG_TYPE_EXPAND_SZ: u32 = 0x0002_0000;
const FLG_ADDREG_TYPE_DWORD: u32 = 0x0001_0001;
const FLG_ADDREG_TYPE_NONE: u32 = 0x0002_0001;
const FLG_DELREG_KEYONLY_COMMON: u32 = 0x2000;

impl Inf {
    pub fn parse(text: &str, dir: &str) -> Inf {
        let mut sections: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut current: Option<String> = None;
        let mut pending = String::new();
        for raw in text.lines() {
            let line = strip_comment(raw);
            let line = line.trim_end();
            // A backslash at the end continues the line.
            if let Some(cont) = line.strip_suffix('\\') {
                pending.push_str(cont);
                continue;
            }
            pending.push_str(line);
            let full = core::mem::take(&mut pending);
            let full = full.trim();
            if full.is_empty() {
                continue;
            }
            if full.starts_with('[') {
                if let Some(end) = full.find(']') {
                    let name = full[1..end].trim().to_ascii_uppercase();
                    sections.entry(name.clone()).or_default();
                    current = Some(name);
                    continue;
                }
            }
            if let Some(s) = &current {
                sections.get_mut(s).unwrap().push(String::from(full));
            }
        }
        let mut strings = BTreeMap::new();
        // Localized strings first; [Strings] fills what they don't have.
        for name in ["STRINGS.0409", "STRINGS"] {
            if let Some(lines) = sections.get(name) {
                for l in lines {
                    if let Some((k, v)) = l.split_once('=') {
                        let key = k.trim().to_ascii_uppercase();
                        strings.entry(key).or_insert_with(|| String::from(unquote(v.trim())));
                    }
                }
            }
        }
        Inf { sections, strings, dir: String::from(dir.trim_end_matches('/')) }
    }

    fn section(&self, name: &str) -> Option<&Vec<String>> {
        self.sections.get(&name.trim().to_ascii_uppercase())
    }

    /// %token% substitution: [Strings], then directory IDs.
    fn expand(&self, s: &str) -> String {
        let mut out = String::new();
        let mut rest = s;
        while let Some(at) = rest.find('%') {
            out.push_str(&rest[..at]);
            let tail = &rest[at + 1..];
            match tail.find('%') {
                Some(0) => {
                    out.push('%');
                    rest = &tail[1..];
                }
                Some(end) => {
                    let token = &tail[..end];
                    let up = token.to_ascii_uppercase();
                    match self.strings.get(&up) {
                        Some(v) => out.push_str(v),
                        None => match up.as_str() {
                            "13" => out.push_str(&self.dir),
                            "10" => out.push_str("\\SystemRoot"),
                            "11" => out.push_str("\\SystemRoot\\System32"),
                            "12" => out.push_str("\\SystemRoot\\System32\\drivers"),
                            _ => {
                                out.push('%');
                                out.push_str(token);
                                out.push('%');
                            }
                        },
                    }
                    rest = &tail[end + 1..];
                }
                None => {
                    out.push('%');
                    rest = tail;
                }
            }
        }
        out.push_str(rest);
        out
    }

    /// One line's fields after `=` (or the whole line): comma separated,
    /// quotes removed, strings substituted.
    fn fields(&self, s: &str) -> Vec<String> {
        split_fields(s).into_iter().map(|f| self.expand(&f)).collect()
    }

    /// A section's `key = value` directives named `key` (case-insensitive),
    /// each value split into its comma-separated items.
    fn directive(&self, section: &str, key: &str) -> Vec<String> {
        let mut out = Vec::new();
        for l in self.section(section).into_iter().flatten() {
            if let Some((k, v)) = l.split_once('=') {
                if k.trim().eq_ignore_ascii_case(key) {
                    out.extend(self.fields(v).into_iter().filter(|f| !f.is_empty()));
                }
            }
        }
        out
    }

    /// The value of a single `key = value` in a section.
    fn value(&self, section: &str, key: &str) -> Option<String> {
        for l in self.section(section).into_iter().flatten() {
            if let Some((k, v)) = l.split_once('=') {
                if k.trim().eq_ignore_ascii_case(key) {
                    return Some(self.expand(unquote(v.trim())));
                }
            }
        }
        None
    }

    /// The install section for the best of `ids` (most preferred first)
    /// any models section names, with the decoration Windows picks
    /// (.NTamd64, then .NT, then none). (section, matched ID).
    pub fn install_section(&self, ids: &[String]) -> Option<(String, String)> {
        let mut best: Option<(usize, String, String)> = None;
        for models in self.models_sections() {
            for l in self.section(&models).into_iter().flatten() {
                let Some((_, v)) = l.split_once('=') else { continue };
                let f = self.fields(v);
                let Some(install) = f.first() else { continue };
                for id in f.iter().skip(1) {
                    if let Some(rank) = ids.iter().position(|w| w.eq_ignore_ascii_case(id.trim())) {
                        if best.as_ref().is_none_or(|b| rank < b.0) {
                            best = Some((rank, install.clone(), id.trim().to_ascii_uppercase()));
                        }
                    }
                }
            }
        }
        let (_, install, id) = best?;
        let section = ["NTAMD64", "NT"]
            .iter()
            .map(|d| format!("{}.{}", install, d))
            .find(|s| self.section(s).is_some())
            .unwrap_or(install);
        Some((section, id))
    }

    /// Models sections: each [Manufacturer] entry's section, decorated for
    /// x64 (NTamd64, NTamd64.10.0...build) where the .inf has those.
    fn models_sections(&self) -> Vec<String> {
        let mut out = Vec::new();
        for l in self.section("MANUFACTURER").into_iter().flatten() {
            let Some((_, v)) = l.split_once('=') else { continue };
            let f = self.fields(v);
            let Some(base) = f.first() else { continue };
            let decorated: Vec<String> = f
                .iter()
                .skip(1)
                .filter(|d| {
                    let d = d.to_ascii_uppercase();
                    d == "NT" || d.starts_with("NTAMD64") || (d.starts_with("NT.") && !d.contains("X86") && !d.contains("ARM"))
                })
                .map(|d| format!("{}.{}", base, d))
                .filter(|s| self.section(s).is_some())
                .collect();
            if decorated.is_empty() {
                out.push(base.clone());
            } else {
                out.extend(decorated);
            }
        }
        out
    }

    /// Apply a section's AddReg and DelReg lists, HKR being `hkr`.
    fn apply_registry(&self, install: &str, hkr: &str) -> usize {
        let mut n = 0;
        for name in self.directive(install, "DelReg") {
            for l in self.section(&name).into_iter().flatten() {
                n += self.del_reg(l, hkr);
            }
        }
        for name in self.directive(install, "AddReg") {
            for l in self.section(&name).into_iter().flatten() {
                n += self.add_reg(l, hkr);
            }
        }
        n
    }

    /// `root, subkey, value name, flags, value...`
    fn add_reg(&self, line: &str, hkr: &str) -> usize {
        let f = self.fields(line);
        let Some(key) = f.first().and_then(|r| root_key(r, f.get(1).map(|s| s.as_str()).unwrap_or(""), hkr)) else { return 0 };
        let name = f.get(2).cloned().unwrap_or_default();
        let flags = f.get(3).and_then(|s| number(s)).unwrap_or(0);
        let data = &f[f.len().min(4)..];
        if crate::nt::registry::kernel_key(&key, true).is_none() {
            return 0;
        }
        if flags & FLG_ADDREG_KEYONLY != 0 {
            return 1;
        }
        if flags & FLG_ADDREG_DELVAL != 0 {
            crate::nt::registry::kernel_delete(&key, Some(&name));
            return 1;
        }
        let existing = crate::nt::registry::kernel_get(&key, &name);
        if flags & FLG_ADDREG_NOCLOBBER != 0 && existing.is_some() {
            return 0;
        }
        if flags & FLG_ADDREG_OVERWRITEONLY != 0 && existing.is_none() {
            return 0;
        }
        let (kind, bytes) = if flags & FLG_ADDREG_BINVALUETYPE != 0 {
            let kind = match flags & 0xFFFF_0001 {
                FLG_ADDREG_TYPE_DWORD => REG_DWORD,
                FLG_ADDREG_TYPE_NONE => REG_NONE,
                1 => REG_BINARY,
                t => t >> 16,
            };
            let bytes: Vec<u8> = if kind == REG_DWORD && data.len() == 1 {
                number(&data[0]).unwrap_or(0).to_le_bytes().to_vec()
            } else {
                data.iter().filter_map(|b| u8::from_str_radix(b.trim().trim_start_matches("0x").trim_start_matches("0X"), 16).ok()).collect()
            };
            (kind, bytes)
        } else {
            match flags & 0xFFFF_0000 {
                FLG_ADDREG_TYPE_MULTI_SZ => {
                    let mut items: Vec<String> = Vec::new();
                    if flags & FLG_ADDREG_APPEND != 0 {
                        if let Some((REG_MULTI_SZ, old)) = &existing {
                            items = multi_sz(old);
                        }
                    }
                    for d in data {
                        if !(flags & FLG_ADDREG_APPEND != 0 && items.iter().any(|i| i.eq_ignore_ascii_case(d))) {
                            items.push(d.clone());
                        }
                    }
                    let mut b: Vec<u8> = Vec::new();
                    for i in &items {
                        b.extend(wide_z(i));
                    }
                    b.extend([0, 0]);
                    (REG_MULTI_SZ, b)
                }
                FLG_ADDREG_TYPE_EXPAND_SZ => (REG_EXPAND_SZ, wide_z(data.first().map(|s| s.as_str()).unwrap_or(""))),
                _ => (REG_SZ, wide_z(data.first().map(|s| s.as_str()).unwrap_or(""))),
            }
        };
        crate::nt::registry::kernel_set(&key, &name, kind, bytes) as usize
    }

    /// `root, subkey[, value name[, flags]]`: a value, or with no value
    /// name the key.
    fn del_reg(&self, line: &str, hkr: &str) -> usize {
        let f = self.fields(line);
        let Some(key) = f.first().and_then(|r| root_key(r, f.get(1).map(|s| s.as_str()).unwrap_or(""), hkr)) else { return 0 };
        let flags = f.get(3).and_then(|s| number(s)).unwrap_or(0);
        match f.get(2) {
            Some(v) if flags & FLG_DELREG_KEYONLY_COMMON == 0 => crate::nt::registry::kernel_delete(&key, Some(v)) as usize,
            _ if f.get(1).is_some_and(|s| !s.is_empty()) => crate::nt::registry::kernel_delete(&key, None) as usize,
            _ => 0,
        }
    }
}

/// Text up to a `;` that isn't inside quotes.
fn strip_comment(line: &str) -> &str {
    let mut quoted = false;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ';' if !quoted => return &line[..i],
            _ => {}
        }
    }
    line
}

fn unquote(s: &str) -> &str {
    s.strip_prefix('"').and_then(|t| t.strip_suffix('"')).unwrap_or(s)
}

/// Comma-separated fields, honouring quotes ("" inside quotes is a quote).
fn split_fields(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(core::mem::take(&mut cur).trim().into()),
            _ => cur.push(c),
        }
    }
    out.push(cur.trim().into());
    out
}

fn number(s: &str) -> Option<u32> {
    let s = s.trim();
    if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u32::from_str_radix(h, 16).ok()
    } else {
        s.parse::<u32>().ok().or_else(|| s.parse::<i32>().ok().map(|v| v as u32))
    }
}

/// The registry key a root abbreviation and subkey name.
fn root_key(root: &str, sub: &str, hkr: &str) -> Option<String> {
    let base = match root.trim().to_ascii_uppercase().as_str() {
        "HKR" => String::from(hkr),
        "HKLM" => String::from("HKLM"),
        "HKCR" => String::from(r"HKLM\SOFTWARE\Classes"),
        "HKU" => String::from("HKU"),
        // Per-user settings for whoever signs in: the default profile.
        "HKCU" => String::from(r"HKU\.DEFAULT"),
        _ => return None,
    };
    let sub = sub.trim().trim_matches('\\');
    Some(if sub.is_empty() { base } else { format!(r"{}\{}", base, sub) })
}

fn wide_z(s: &str) -> Vec<u8> {
    s.encode_utf16().chain(core::iter::once(0)).flat_map(|u| u.to_le_bytes()).collect()
}

fn multi_sz(b: &[u8]) -> Vec<String> {
    let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    w.split(|&c| c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
}

/// The .inf for the driver at `sys`: `<name>.inf` beside it, else any .inf
/// in its directory whose AddService installs `<name>.sys` (a vendor
/// package names its .inf after the package, not the driver).
pub fn find_for(sys: &str) -> Option<(String, String)> {
    let base = sys.trim_end_matches(".sys").trim_end_matches(".SYS");
    let own = format!("{}.inf", base);
    if let Ok(t) = crate::fs::vfs::VFS.read_file(&own) {
        return Some((own, String::from_utf8_lossy(&t).into_owned()));
    }
    let (dir, file) = sys.rsplit_once('/').unwrap_or(("", sys));
    let dir = if dir.is_empty() { "/" } else { dir };
    let entries = crate::fs::vfs::VFS.list_dir(dir).ok()?;
    let needle = file.to_ascii_lowercase();
    for e in entries {
        let name = e.name.to_ascii_lowercase();
        if !name.ends_with(".inf") {
            continue;
        }
        let path = format!("{}/{}", dir.trim_end_matches('/'), e.name);
        let Ok(t) = crate::fs::vfs::VFS.read_file(&path) else { continue };
        let text = String::from_utf8_lossy(&t).into_owned();
        if text.lines().any(|l| {
            let l = strip_comment(l).to_ascii_lowercase();
            l.trim_start().starts_with("servicebinary") && l.trim_end().ends_with(&needle)
        }) {
            return Some((path, text));
        }
    }
    None
}

/// Before DriverEntry: choose the install section for the best of `ids`
/// (the devices present, then IDs typed after DRIVER LOAD) and install the
/// service key of `service` from it. The .inf is kept for the devices'
/// AddReg (`install_device`). Returns what was done, for the log.
pub fn install_service(service: &str, inf_path: &str, text: &str, ids: &[String]) -> Option<String> {
    let dir = inf_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("/");
    let inf = Inf::parse(text, dir);
    let (install, id) = inf.install_section(ids)?;
    let skey = format!(r"HKLM\SYSTEM\CurrentControlSet\Services\{}", service);
    let mut values = 0;
    let mut found = false;
    for l in inf.section(&format!("{}.Services", install)).into_iter().flatten() {
        let Some((k, v)) = l.split_once('=') else { continue };
        if !k.trim().eq_ignore_ascii_case("AddService") {
            continue;
        }
        let f = inf.fields(v);
        if !f.first().is_some_and(|n| n.eq_ignore_ascii_case(service)) {
            continue;
        }
        found = true;
        let Some(sec) = f.get(2) else { continue };
        let _ = crate::nt::registry::kernel_key(&skey, true);
        for (inf_name, reg_name) in [("ServiceType", "Type"), ("StartType", "Start"), ("ErrorControl", "ErrorControl")] {
            if let Some(n) = inf.value(sec, inf_name).and_then(|v| number(&v)) {
                crate::nt::registry::kernel_set(&skey, reg_name, REG_DWORD, n.to_le_bytes().to_vec());
                values += 1;
            }
        }
        for (inf_name, reg_name, kind) in [
            ("ServiceBinary", "ImagePath", REG_EXPAND_SZ),
            ("LoadOrderGroup", "Group", REG_SZ),
            ("DisplayName", "DisplayName", REG_SZ),
            ("Description", "Description", REG_SZ),
        ] {
            if let Some(v) = inf.value(sec, inf_name) {
                crate::nt::registry::kernel_set(&skey, reg_name, kind, wide_z(&v));
                values += 1;
            }
        }
        values += inf.apply_registry(sec, &skey);
    }
    if !found {
        return None;
    }
    let what = format!("{} [{}] for {}: {} service value(s)", inf_path, install, id, values);
    let mut list = INSTALLED.lock();
    list.retain(|i| !i.service.eq_ignore_ascii_case(service));
    list.push(Installed { service: String::from(service), inf });
    Some(what)
}

/// Before a device's AddDevice: its install section's AddReg (HKR the
/// driver key) and .HW AddReg (HKR the hardware key), and the service
/// association. `ids`: the device's hardware then compatible IDs.
pub fn install_device(service: &str, ids: &[String], driver_key: &str, device_key: &str) -> Option<String> {
    let list = INSTALLED.lock();
    let inf = &list.iter().find(|i| i.service.eq_ignore_ascii_case(service))?.inf;
    let (install, id) = inf.install_section(ids)?;
    let _ = crate::nt::registry::kernel_key(driver_key, true);
    let params = format!(r"{}\Device Parameters", device_key);
    let _ = crate::nt::registry::kernel_key(&params, true);
    let mut n = inf.apply_registry(&install, driver_key);
    n += inf.apply_registry(&format!("{}.HW", install), &params);
    // The driver key records what was installed, as Windows' does.
    for (name, v) in [("InfSection", install.as_str()), ("MatchingDeviceId", id.as_str())] {
        crate::nt::registry::kernel_set(driver_key, name, REG_SZ, wide_z(&v.to_ascii_lowercase()));
    }
    if let Some(ver) = inf.value("Version", "DriverVer") {
        let mut parts = ver.split(',');
        if let (Some(date), Some(v)) = (parts.next(), parts.next()) {
            crate::nt::registry::kernel_set(driver_key, "DriverDate", REG_SZ, wide_z(date.trim()));
            crate::nt::registry::kernel_set(driver_key, "DriverVersion", REG_SZ, wide_z(v.trim()));
        }
    }
    if let Some(p) = inf.value("Version", "Provider") {
        crate::nt::registry::kernel_set(driver_key, "ProviderName", REG_SZ, wide_z(&p));
    }
    Some(format!("[{}] for {}: {} value(s)", install, id, n))
}

/// Forget a driver's .inf when it unloads.
pub fn forget(service: &str) {
    INSTALLED.lock().retain(|i| !i.service.eq_ignore_ascii_case(service));
}
