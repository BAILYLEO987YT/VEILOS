//! Native packages (`.vpk`, NATIVE_ABI_DESIGN.md §11): developer keys,
//! building and signing a package, and checking one as the kernel will.
//!
//!   veilpack keygen -o KEY
//!   veilpack package --key KEY PROGRAM.exe [--file SRC[=DEST]]... [--dir DIR[=DEST]]... -o APP.vpk
//!   veilpack inspect APP.vpk

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use veil_abi::{package, package_header_size, valid_package_path, Manifest, Package};

use crate::pe::Pe;
use crate::{is_windows_dll, is_windows_subsystem, print_manifest, read_pe, verify, verify_windows, Result};

/// The first line of a key file.
const KEY_HEADER: &str = "VEILOS developer key 1";

/// A key's fingerprint, as `PKG` and the install dialog show it.
pub fn fingerprint(key: &[u8; 32]) -> String {
    let h = blake3::hash(key);
    let fp: [u8; 16] = h.as_bytes()[..16].try_into().expect("16 bytes");
    String::from_utf8(veil_abi::format_fingerprint(&fp).to_vec()).expect("hex")
}

// -----| keygen |-----

pub fn keygen(args: &[String]) -> Result<()> {
    let ["-o", out] = args.iter().map(String::as_str).collect::<Vec<_>>()[..] else {
        return Err("usage: veilpack keygen -o KEY".into());
    };
    if Path::new(out).exists() {
        return Err(format!("{out} exists; a new key can't sign updates of apps the old one signed, so veilpack won't overwrite it"));
    }
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed).map_err(|e| format!("no random numbers from the system: {e}"))?;
    let key = SigningKey::from_bytes(&seed);
    let text = format!(
        "{KEY_HEADER}\n\
         # Keep this file secret and keep a copy: whoever has it can sign\n\
         # updates of your apps, and without it you can't.\n\
         seed={}\n",
        hex(&seed)
    );
    write_private(out, text.as_bytes())?;
    println!("{out}: a new developer key, fingerprint {}", fingerprint(key.verifying_key().as_bytes()));
    Ok(())
}

#[cfg(unix)]
fn write_private(path: &str, data: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("{path}: {e}"))?;
    f.write_all(data).map_err(|e| format!("{path}: {e}"))
}

#[cfg(not(unix))]
fn write_private(path: &str, data: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(|e| format!("{path}: {e}"))?;
    f.write_all(data).map_err(|e| format!("{path}: {e}"))
}

fn read_key(path: &str) -> Result<SigningKey> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    if text.lines().next().map(str::trim) != Some(KEY_HEADER) {
        return Err(format!("{path} isn't a VEILOS developer key (make one with veilpack keygen)"));
    }
    let seed = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("seed="))
        .ok_or(format!("{path}: no seed= line"))?;
    let bytes = unhex(seed.trim()).filter(|b| b.len() == 32).ok_or(format!("{path}: the seed isn't 64 hex digits"))?;
    Ok(SigningKey::from_bytes(&bytes.try_into().expect("32 bytes")))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

// -----| package |-----

/// A file going into the package: where it comes from, where it goes.
struct Item {
    src: PathBuf,
    dest: String,
    entry: bool,
}

pub fn build(args: &[String]) -> Result<()> {
    const USAGE: &str = "usage: veilpack package --key KEY PROGRAM.exe [--file SRC[=DEST]]... [--dir DIR[=DEST]]... -o APP.vpk";
    let (mut key, mut program, mut output) = (None, None, None);
    let mut extra: Vec<(String, bool)> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--key" => key = it.next(),
            "-o" => output = it.next(),
            "--file" => extra.push((it.next().ok_or(USAGE)?.clone(), false)),
            "--dir" => extra.push((it.next().ok_or(USAGE)?.clone(), true)),
            _ if program.is_none() && !a.starts_with('-') => program = Some(a),
            _ => return Err(USAGE.into()),
        }
    }
    let (Some(key_path), Some(program), Some(output)) = (key, program, output) else {
        return Err(USAGE.into());
    };
    let key = read_key(key_path)?;

    // The program: packed already, as the kernel will check it.
    let image = read_pe(program)?;
    let windows = is_windows_subsystem(image.subsystem());
    if windows {
        verify_windows(&image).map_err(|e| format!("{program}: {e}"))?;
    } else {
        verify(&image, &[]).map_err(|e| format!("{program}: {e}"))?;
    }
    let section = image.section(&veil_abi::SECTION_NAME).ok_or(format!("{program}: no .veil section"))?;
    let manifest_bytes = image.section_data(section).map_err(|e| e.to_string())?.to_vec();
    let manifest = Manifest::parse(&manifest_bytes).map_err(|e| format!("{program}: {}", e.describe()))?;
    let dir = Path::new(program).parent().map(Path::to_path_buf).unwrap_or_default();
    let name = Path::new(program).file_name().and_then(|n| n.to_str()).ok_or(format!("{program}: no file name"))?;

    let mut items = vec![Item { src: PathBuf::from(program), dest: name.to_string(), entry: true }];
    // Its UI scripts: loaded from the app's folder, so they must be in it.
    for ui in manifest.ui_scripts() {
        let rel = ui.trim_start_matches("./");
        if rel.starts_with('/') {
            return Err(format!("{program}: UI script {ui} isn't in the app's folder; the kernel would refuse it"));
        }
        items.push(Item { src: dir.join(rel), dest: rel.to_string(), entry: false });
    }
    // Its own DLLs, and theirs, from the program's folder.
    let mut todo: Vec<Pe> = vec![image];
    let mut seen_dlls: Vec<String> = Vec::new();
    while let Some(pe) = todo.pop() {
        for imp in pe.imports().map_err(|e| e.to_string())? {
            let lower = imp.dll.to_ascii_lowercase();
            if lower == veil_abi::DLL_NAME.to_ascii_lowercase() || is_windows_dll(&lower) || seen_dlls.contains(&lower) {
                continue;
            }
            seen_dlls.push(lower);
            let src = dir.join(&imp.dll);
            if !src.exists() {
                if windows {
                    // Maybe one VEILOS has for Windows programs.
                    println!("  note: {} isn't next to the program; it must come from the system", imp.dll);
                    continue;
                }
                return Err(format!("{program} imports {}, which isn't next to it: a native app's own DLLs go in its package", imp.dll));
            }
            todo.push(read_pe(&src.to_string_lossy())?);
            items.push(Item { src, dest: imp.dll.clone(), entry: false });
        }
    }
    for (spec, is_dir) in extra {
        let (src, dest) = match spec.split_once('=') {
            Some((s, d)) => (s.to_string(), d.trim_matches('/').to_string()),
            None if is_dir => (spec.clone(), String::new()),
            None => {
                let n = Path::new(&spec).file_name().and_then(|n| n.to_str()).ok_or(format!("{spec}: no file name"))?;
                (spec.clone(), n.to_string())
            }
        };
        if is_dir {
            add_dir(&mut items, Path::new(&src), &dest)?;
        } else {
            items.push(Item { src: PathBuf::from(src), dest, entry: false });
        }
    }

    // The same rules the kernel applies, and the same file only once.
    let mut by_dest: BTreeMap<String, usize> = BTreeMap::new();
    for (i, item) in items.iter().enumerate() {
        if !valid_package_path(&item.dest) {
            return Err(format!("{}: \"{}\" can't be a path in a package (relative, `/`-separated, no `..`)", item.src.display(), item.dest));
        }
        if let Some(&j) = by_dest.get(&item.dest.to_ascii_lowercase()) {
            return Err(format!("{} and {} both go to {}", items[j].src.display(), item.src.display(), item.dest));
        }
        by_dest.insert(item.dest.to_ascii_lowercase(), i);
    }

    let mut data = Vec::new();
    for item in &items {
        data.push(std::fs::read(&item.src).map_err(|e| format!("{}: {e}", item.src.display()))?);
    }
    let bytes = encode(&key, &items, &data)?;
    // Read back exactly as the kernel will.
    let summary = check_bytes(&bytes).map_err(|e| format!("{output}: the package just made fails its own check: {e}"))?;
    std::fs::write(output, &bytes).map_err(|e| format!("{output}: {e}"))?;
    println!(
        "{output}: \"{}\" ({}) version {:?}, {} file(s), {} bytes; key fingerprint {}",
        manifest.name,
        manifest.id,
        manifest.version,
        items.len(),
        bytes.len(),
        summary.fingerprint
    );
    for item in &items {
        println!("  {}{}", item.dest, if item.entry { "  (runs)" } else { "" });
    }
    Ok(())
}

fn add_dir(items: &mut Vec<Item>, dir: &Path, dest: &str) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .collect::<std::result::Result<_, _>>()
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().into_string().map_err(|n| format!("{}: a name that isn't UTF-8: {n:?}", dir.display()))?;
        let d = if dest.is_empty() { name.clone() } else { format!("{dest}/{name}") };
        let ty = e.file_type().map_err(|err| format!("{}: {err}", e.path().display()))?;
        if ty.is_dir() {
            add_dir(items, &e.path(), &d)?;
        } else if ty.is_file() {
            items.push(Item { src: e.path(), dest: d, entry: false });
        }
    }
    Ok(())
}

/// The package's bytes: the header (see veil_abi::package), signed, then
/// the files.
fn encode(key: &SigningKey, items: &[Item], data: &[Vec<u8>]) -> Result<Vec<u8>> {
    if items.len() > package::MAX_FILES {
        return Err(format!("{} files; a package holds at most {}", items.len(), package::MAX_FILES));
    }
    let paths: Vec<u8> = items.iter().flat_map(|i| i.dest.bytes()).collect();
    let size = package_header_size(items.len(), paths.len());
    if size > package::MAX_HEADER {
        return Err(format!("the index is {size} bytes; at most {}", package::MAX_HEADER));
    }
    let mut out = vec![0u8; size];
    out[0..8].copy_from_slice(&package::MAGIC);
    out[8..12].copy_from_slice(&(size as u32).to_le_bytes());
    out[12..16].copy_from_slice(&package::FORMAT.to_le_bytes());
    out[16..48].copy_from_slice(key.verifying_key().as_bytes());
    out[48..52].copy_from_slice(&(items.len() as u32).to_le_bytes());
    out[52..56].copy_from_slice(&(paths.len() as u32).to_le_bytes());
    let (mut offset, mut path_off) = (size as u64, 0u32);
    for (i, (item, bytes)) in items.iter().zip(data).enumerate() {
        if bytes.len() as u64 > package::MAX_FILE {
            return Err(format!("{} is over {} bytes", item.src.display(), package::MAX_FILE));
        }
        let e = &mut out[package::FIXED_SIZE + i * package::ENTRY_SIZE..][..package::ENTRY_SIZE];
        e[0..8].copy_from_slice(&offset.to_le_bytes());
        e[8..16].copy_from_slice(&(bytes.len() as u64).to_le_bytes());
        e[16..20].copy_from_slice(&path_off.to_le_bytes());
        e[20..24].copy_from_slice(&(item.dest.len() as u32).to_le_bytes());
        e[24..28].copy_from_slice(&package::STORED.to_le_bytes());
        e[28..32].copy_from_slice(&(if item.entry { package::ENTRY } else { 0 }).to_le_bytes());
        e[32..64].copy_from_slice(blake3::hash(bytes).as_bytes());
        offset += bytes.len() as u64;
        path_off += item.dest.len() as u32;
    }
    let at = package::FIXED_SIZE + items.len() * package::ENTRY_SIZE;
    out[at..at + paths.len()].copy_from_slice(&paths);
    let signature = key.sign(&out[..size - package::SIGNATURE_SIZE]);
    out[size - package::SIGNATURE_SIZE..].copy_from_slice(&signature.to_bytes());
    for bytes in data {
        out.extend_from_slice(bytes);
    }
    if out.len() as u64 > package::MAX_TOTAL {
        return Err(format!("the package would be {} bytes; at most {}", out.len(), package::MAX_TOTAL));
    }
    Ok(out)
}

// -----| inspect |-----

struct Summary {
    fingerprint: String,
}

/// Everything the kernel checks before installing: the layout, the
/// signature, every file's hash, and the program's manifest.
fn check_bytes(bytes: &[u8]) -> Result<Summary> {
    let n = Package::header_size(bytes).map_err(|e| e.describe().to_string())?;
    let header = bytes.get(..n).ok_or("shorter than its header")?;
    let pkg = Package::parse(header, bytes.len() as u64).map_err(|e| e.describe().to_string())?;
    let key = VerifyingKey::from_bytes(pkg.key()).map_err(|_| "its key isn't a valid Ed25519 key")?;
    key.verify(pkg.signed(), &Signature::from_bytes(pkg.signature()))
        .map_err(|_| "its signature doesn't match its key: changed since it was signed")?;
    for e in pkg.entries() {
        let data = &bytes[e.offset as usize..(e.offset + e.size) as usize];
        if blake3::hash(data).as_bytes() != &e.hash {
            return Err(format!("{} doesn't match its hash: changed since it was signed", e.path));
        }
    }
    let entry = pkg.entry_program();
    let image = Pe::parse(bytes[entry.offset as usize..(entry.offset + entry.size) as usize].to_vec())
        .map_err(|e| format!("{}: {e}", entry.path))?;
    if is_windows_subsystem(image.subsystem()) {
        verify_windows(&image)
    } else {
        verify(&image, &[])
    }
    .map_err(|e| format!("{}: {e}", entry.path))?;
    Ok(Summary { fingerprint: fingerprint(pkg.key()) })
}

pub fn inspect(args: &[String]) -> Result<()> {
    let [path] = args else { return Err("usage: veilpack inspect APP.vpk".into()) };
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let result = check_bytes(&bytes);
    // Print what can be read, valid or not.
    if let Ok(n) = Package::header_size(&bytes) {
        if let Some(Ok(pkg)) = bytes.get(..n).map(|h| Package::parse(h, bytes.len() as u64)) {
            println!("{path}: package format {}, {} file(s), key fingerprint {}", package::FORMAT, pkg.len(), fingerprint(pkg.key()));
            for e in pkg.entries() {
                println!("  {:>10}  {}{}", e.size, e.path, if e.flags & package::ENTRY != 0 { "  (runs)" } else { "" });
            }
            let entry = pkg.entry_program();
            if let Ok(image) = Pe::parse(bytes[entry.offset as usize..(entry.offset + entry.size) as usize].to_vec()) {
                if let Some(s) = image.section(&veil_abi::SECTION_NAME) {
                    if let Ok(m) = image.section_data(s).map_err(|e| e.to_string()).and_then(|d| Manifest::parse(d).map_err(|e| e.describe().to_string())) {
                        print_manifest(&m);
                    }
                }
            }
        }
    }
    match result {
        Ok(_) => {
            println!("  OK: signed by its key, every file matches");
            Ok(())
        }
        Err(e) => Err(format!("{path}: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[42u8; 32])
    }

    /// A package of plain files (no program check): layout and signature.
    fn files(list: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let items: Vec<Item> = list.iter().map(|(d, _, e)| Item { src: PathBuf::from(d), dest: d.to_string(), entry: *e }).collect();
        let data: Vec<Vec<u8>> = list.iter().map(|f| f.1.to_vec()).collect();
        encode(&key(), &items, &data).unwrap()
    }

    fn verify_only(bytes: &[u8]) -> Result<()> {
        let n = Package::header_size(bytes).map_err(|e| e.describe().to_string())?;
        let pkg = Package::parse(&bytes[..n], bytes.len() as u64).map_err(|e| e.describe().to_string())?;
        let k = VerifyingKey::from_bytes(pkg.key()).map_err(|_| "signature".to_string())?;
        k.verify(pkg.signed(), &Signature::from_bytes(pkg.signature())).map_err(|_| "signature".to_string())?;
        for e in pkg.entries() {
            if blake3::hash(&bytes[e.offset as usize..(e.offset + e.size) as usize]).as_bytes() != &e.hash {
                return Err(format!("hash {}", e.path));
            }
        }
        Ok(())
    }

    #[test]
    fn signed_and_checked() {
        let b = files(&[("app.exe", b"MZ....", true), ("ui/main.vsh", b"window {}", false)]);
        verify_only(&b).unwrap();
        // A byte of a file, of the index, of the key.
        let mut t = b.clone();
        *t.last_mut().unwrap() ^= 1;
        assert_eq!(verify_only(&t), Err("hash ui/main.vsh".into()));
        let mut t = b.clone();
        t[package::FIXED_SIZE + 8] ^= 1; // the first file's size
        assert!(verify_only(&t).is_err());
        let mut t = b.clone();
        t[20] ^= 1;
        assert_eq!(verify_only(&t), Err("signature".into()));
        // Another key's signature over the same index.
        let mut t = b.clone();
        let n = Package::header_size(&t).unwrap();
        let other = SigningKey::from_bytes(&[7u8; 32]).sign(&t[..n - 64]);
        t[n - 64..n].copy_from_slice(&other.to_bytes());
        assert_eq!(verify_only(&t), Err("signature".into()));
    }

    #[test]
    fn key_file_round_trip() {
        assert_eq!(unhex(&hex(&[0, 1, 0xab, 0xff])), Some(vec![0, 1, 0xab, 0xff]));
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("zz"), None);
        let dir = std::env::temp_dir().join(format!("veilpack-key-test-{}", std::process::id()));
        let _ = std::fs::remove_file(&dir);
        let p = dir.to_string_lossy().to_string();
        keygen(&["-o".into(), p.clone()]).unwrap();
        let k = read_key(&p).unwrap();
        assert_eq!(fingerprint(k.verifying_key().as_bytes()).len(), 39);
        // No overwriting a key.
        assert!(keygen(&["-o".into(), p.clone()]).is_err());
        std::fs::remove_file(&dir).unwrap();
    }
}
