//! Native packages (`.vpk`, NATIVE_ABI_DESIGN.md §11): developer keys,
//! building and signing a package, and checking one as the kernel will.
//!
//!   veilpack keygen -o KEY
//!   veilpack pubkey KEY
//!   veilpack handover --key OLD_KEY --to NEW_KEY|PUBLIC_HEX --id APP_ID -o FILE
//!   veilpack package --key KEY [--handover FILE]... PROGRAM.exe [--file SRC[=DEST]]... [--dir DIR[=DEST]]... -o APP.vpk
//!   veilpack inspect APP.vpk

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use veil_abi::{handover_message, package, package_header_size_with, valid_id, valid_package_path, Manifest, Package};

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

// -----| key handover |-----

/// The first line of a handover file.
const HANDOVER_HEADER: &str = "VEILOS key handover 1";

/// One key handing an app over to another, signed by the old key.
#[derive(Clone, Debug, PartialEq, Eq)]
struct HandoverFile {
    id: String,
    old: [u8; 32],
    new: [u8; 32],
    signature: [u8; 64],
}

/// Whether `old` signed the handover of `id` to `new`.
fn handover_signed(id: &str, old: &[u8; 32], new: &[u8; 32], signature: &[u8; 64]) -> bool {
    let mut m = [0u8; package::HANDOVER_MESSAGE_MAX];
    let Some(n) = handover_message(id, old, new, &mut m) else { return false };
    VerifyingKey::from_bytes(old).is_ok_and(|k| k.verify_strict(&m[..n], &Signature::from_bytes(signature)).is_ok())
}

pub fn pubkey(args: &[String]) -> Result<()> {
    let [path] = args else { return Err("usage: veilpack pubkey KEY".into()) };
    let key = read_key(path)?;
    let public = key.verifying_key();
    println!("public={}", hex(public.as_bytes()));
    println!("fingerprint {}", fingerprint(public.as_bytes()));
    Ok(())
}

/// A public key: 64 hex digits, or a key file's public half.
fn read_public(spec: &str) -> Result<[u8; 32]> {
    let bytes = match unhex(spec.trim()).filter(|b| b.len() == 32) {
        Some(b) => b.try_into().expect("32 bytes"),
        None if Path::new(spec).is_file() => return Ok(read_key(spec)?.verifying_key().to_bytes()),
        None => return Err(format!("{spec}: neither a key file nor a public key (64 hex digits, from veilpack pubkey)")),
    };
    VerifyingKey::from_bytes(&bytes).map_err(|_| format!("{spec}: not a valid Ed25519 public key"))?;
    Ok(bytes)
}

pub fn handover(args: &[String]) -> Result<()> {
    const USAGE: &str = "usage: veilpack handover --key OLD_KEY --to NEW_KEY|PUBLIC_HEX --id APP_ID -o FILE";
    let (mut key, mut to, mut id, mut output) = (None, None, None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let slot = match a.as_str() {
            "--key" => &mut key,
            "--to" => &mut to,
            "--id" => &mut id,
            "-o" => &mut output,
            _ => return Err(USAGE.into()),
        };
        *slot = Some(it.next().ok_or(USAGE)?.clone());
    }
    let (Some(key), Some(to), Some(id), Some(output)) = (key, to, id, output) else {
        return Err(USAGE.into());
    };
    if !valid_id(&id) {
        return Err(format!("{id}: not an app ID (lower case letters, digits, . - _), as in the app's veil.toml"));
    }
    let old = read_key(&key)?;
    let new = read_public(&to)?;
    if &new == old.verifying_key().as_bytes() {
        return Err("that's the same key: nothing to hand over".into());
    }
    let old_public = old.verifying_key().to_bytes();
    let mut m = [0u8; package::HANDOVER_MESSAGE_MAX];
    let n = handover_message(&id, &old_public, &new, &mut m).expect("checked id");
    let signature = old.sign(&m[..n]).to_bytes();
    let text = format!(
        "{HANDOVER_HEADER}\n\
         # {id}: the key {} hands this app over to the key {}.\n\
         # Give it to veilpack package --handover with every package the new\n\
         # key signs; it holds no secret.\n\
         id={id}\nold={}\nnew={}\nsignature={}\n",
        fingerprint(&old_public),
        fingerprint(&new),
        hex(&old_public),
        hex(&new),
        hex(&signature)
    );
    std::fs::write(&output, text).map_err(|e| format!("{output}: {e}"))?;
    println!("{output}: {id} handed over from key {} to key {}", fingerprint(&old_public), fingerprint(&new));
    Ok(())
}

fn read_handover(path: &str) -> Result<HandoverFile> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    if text.lines().next().map(str::trim) != Some(HANDOVER_HEADER) {
        return Err(format!("{path} isn't a key handover (make one with veilpack handover)"));
    }
    let field = |name: &str| -> Result<String> {
        text.lines()
            .find_map(|l| l.trim().strip_prefix(name).and_then(|r| r.strip_prefix('=')))
            .map(|v| v.trim().to_string())
            .ok_or(format!("{path}: no {name}= line"))
    };
    let bytes = |name: &str, len: usize| -> Result<Vec<u8>> {
        unhex(&field(name)?).filter(|b| b.len() == len).ok_or(format!("{path}: {name} isn't {} hex digits", len * 2))
    };
    let h = HandoverFile {
        id: field("id")?,
        old: bytes("old", 32)?.try_into().expect("32 bytes"),
        new: bytes("new", 32)?.try_into().expect("32 bytes"),
        signature: bytes("signature", 64)?.try_into().expect("64 bytes"),
    };
    if !handover_signed(&h.id, &h.old, &h.new, &h.signature) {
        return Err(format!("{path}: its signature doesn't match its old key: changed since it was made"));
    }
    Ok(h)
}

/// Put `given` in order, oldest first, as one chain ending at `key`, for
/// app `id`: every one of them must be on it.
fn chain(id: &str, key: &[u8; 32], given: Vec<(String, HandoverFile)>) -> Result<Vec<HandoverFile>> {
    if given.len() > package::MAX_HANDOVERS {
        return Err(format!("{} handovers; a package carries at most {}", given.len(), package::MAX_HANDOVERS));
    }
    for (path, h) in &given {
        if h.id != id {
            return Err(format!("{path} hands over {}, not this app ({id})", h.id));
        }
    }
    let mut left = given;
    let mut out: Vec<HandoverFile> = Vec::new();
    let mut to = *key;
    while let Some(i) = left.iter().position(|(_, h)| h.new == to) {
        let (_, h) = left.remove(i);
        if h.old == *key || out.iter().any(|o| o.old == h.old) {
            return Err(format!("the handovers go round in a circle at key {}", fingerprint(&h.old)));
        }
        to = h.old;
        out.insert(0, h);
    }
    if let Some((path, h)) = left.first() {
        return Err(format!(
            "{path} (key {} to {}) doesn't lead to the key signing this package ({}): give every handover between them",
            fingerprint(&h.old),
            fingerprint(&h.new),
            fingerprint(key)
        ));
    }
    Ok(out)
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
    const USAGE: &str = "usage: veilpack package --key KEY [--handover FILE]... PROGRAM.exe [--file SRC[=DEST]]... [--dir DIR[=DEST]]... -o APP.vpk";
    let (mut key, mut program, mut output) = (None, None, None);
    let mut extra: Vec<(String, bool)> = Vec::new();
    let mut handovers: Vec<String> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--key" => key = it.next(),
            "-o" => output = it.next(),
            "--file" => extra.push((it.next().ok_or(USAGE)?.clone(), false)),
            "--dir" => extra.push((it.next().ok_or(USAGE)?.clone(), true)),
            "--handover" => handovers.push(it.next().ok_or(USAGE)?.clone()),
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
    let given = handovers.iter().map(|p| Ok((p.clone(), read_handover(p)?))).collect::<Result<Vec<_>>>()?;
    let handovers = chain(&manifest.id, key.verifying_key().as_bytes(), given)?;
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
    let bytes = encode(&key, &handovers, &items, &data)?;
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
    for h in &handovers {
        println!("  handover: key {} to key {}", fingerprint(&h.old), fingerprint(&h.new));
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
fn encode(key: &SigningKey, handovers: &[HandoverFile], items: &[Item], data: &[Vec<u8>]) -> Result<Vec<u8>> {
    if items.len() > package::MAX_FILES {
        return Err(format!("{} files; a package holds at most {}", items.len(), package::MAX_FILES));
    }
    let paths: Vec<u8> = items.iter().flat_map(|i| i.dest.bytes()).collect();
    // Format 1 unless there are handovers, so older VEILOS reads it.
    let (format, fixed) = if handovers.is_empty() {
        (package::FORMAT, package::FIXED_SIZE)
    } else {
        (package::FORMAT_HANDOVER, package::FIXED_SIZE_2)
    };
    let size = package_header_size_with(items.len(), handovers.len(), paths.len());
    if size > package::MAX_HEADER {
        return Err(format!("the index is {size} bytes; at most {}", package::MAX_HEADER));
    }
    let mut out = vec![0u8; size];
    out[0..8].copy_from_slice(&package::MAGIC);
    out[8..12].copy_from_slice(&(size as u32).to_le_bytes());
    out[12..16].copy_from_slice(&format.to_le_bytes());
    out[16..48].copy_from_slice(key.verifying_key().as_bytes());
    out[48..52].copy_from_slice(&(items.len() as u32).to_le_bytes());
    out[52..56].copy_from_slice(&(paths.len() as u32).to_le_bytes());
    if !handovers.is_empty() {
        out[56..60].copy_from_slice(&(handovers.len() as u32).to_le_bytes());
    }
    let (mut offset, mut path_off) = (size as u64, 0u32);
    for (i, (item, bytes)) in items.iter().zip(data).enumerate() {
        if bytes.len() as u64 > package::MAX_FILE {
            return Err(format!("{} is over {} bytes", item.src.display(), package::MAX_FILE));
        }
        let e = &mut out[fixed + i * package::ENTRY_SIZE..][..package::ENTRY_SIZE];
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
    let mut at = fixed + items.len() * package::ENTRY_SIZE;
    for h in handovers {
        out[at..at + 32].copy_from_slice(&h.old);
        out[at + 32..at + 64].copy_from_slice(&h.new);
        out[at + 64..at + 128].copy_from_slice(&h.signature);
        at += package::HANDOVER_SIZE;
    }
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

/// The app ID in a program's manifest.
fn app_id(image: &Pe) -> Result<String> {
    let s = image.section(&veil_abi::SECTION_NAME).ok_or("no .veil section")?;
    let m = Manifest::parse(image.section_data(s).map_err(|e| e.to_string())?).map_err(|e| e.describe().to_string())?;
    Ok(m.id.to_ascii_lowercase())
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
    // Every handover signed by its old key, for this app.
    let id = app_id(&image).map_err(|e| format!("{}: {e}", entry.path))?;
    for h in pkg.handovers() {
        if !handover_signed(&id, h.old, h.new, h.signature) {
            return Err(format!(
                "the handover from key {} to key {} isn't signed by the old key for {id}",
                fingerprint(h.old),
                fingerprint(h.new)
            ));
        }
    }
    Ok(Summary { fingerprint: fingerprint(pkg.key()) })
}

pub fn inspect(args: &[String]) -> Result<()> {
    let [path] = args else { return Err("usage: veilpack inspect APP.vpk".into()) };
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let result = check_bytes(&bytes);
    // Print what can be read, valid or not.
    if let Ok(n) = Package::header_size(&bytes) {
        if let Some(Ok(pkg)) = bytes.get(..n).map(|h| Package::parse(h, bytes.len() as u64)) {
            println!("{path}: package format {}, {} file(s), key fingerprint {}", pkg.format(), pkg.len(), fingerprint(pkg.key()));
            for e in pkg.entries() {
                println!("  {:>10}  {}{}", e.size, e.path, if e.flags & package::ENTRY != 0 { "  (runs)" } else { "" });
            }
            for h in pkg.handovers() {
                println!("  handover: key {} to key {}", fingerprint(h.old), fingerprint(h.new));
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
        encode(&key(), &[], &items, &data).unwrap()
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

    fn signed_handover(id: &str, old: &SigningKey, new: &SigningKey) -> HandoverFile {
        let (o, n) = (old.verifying_key().to_bytes(), new.verifying_key().to_bytes());
        let mut m = [0u8; package::HANDOVER_MESSAGE_MAX];
        let len = handover_message(id, &o, &n, &mut m).unwrap();
        HandoverFile { id: id.into(), old: o, new: n, signature: old.sign(&m[..len]).to_bytes() }
    }

    #[test]
    fn handovers_chain_and_sign() {
        let (a, b, c) = (SigningKey::from_bytes(&[1; 32]), SigningKey::from_bytes(&[2; 32]), SigningKey::from_bytes(&[3; 32]));
        let id = "org.example.app";
        let ab = signed_handover(id, &a, &b);
        let bc = signed_handover(id, &b, &c);
        assert!(handover_signed(id, &ab.old, &ab.new, &ab.signature));
        // Bound to the app, the keys and the direction.
        assert!(!handover_signed("org.example.other", &ab.old, &ab.new, &ab.signature));
        assert!(!handover_signed(id, &ab.new, &ab.old, &ab.signature));
        assert!(!handover_signed(id, &ab.old, &bc.new, &ab.signature));

        // Given in any order, put oldest first.
        let c_pub = c.verifying_key().to_bytes();
        let got = chain(id, &c_pub, vec![("bc".into(), bc.clone()), ("ab".into(), ab.clone())]).unwrap();
        assert_eq!(got, vec![ab.clone(), bc.clone()]);
        // One that doesn't lead to the signing key, another app's, a gap.
        assert!(chain(id, &c_pub, vec![("ab".into(), ab.clone())]).is_err());
        assert!(chain("org.example.other", &c_pub, vec![("bc".into(), bc.clone())]).is_err());
        assert!(chain(id, &b.verifying_key().to_bytes(), vec![("ab".into(), ab.clone()), ("bc".into(), bc.clone())]).is_err());

        // Into a package and back: format 2, the same chain, the signature
        // over all of it.
        let items = vec![Item { src: PathBuf::from("app.exe"), dest: "app.exe".into(), entry: true }];
        let bytes = encode(&c, &got, &items, &[b"MZ".to_vec()]).unwrap();
        verify_only(&bytes).unwrap();
        let n = Package::header_size(&bytes).unwrap();
        let p = Package::parse(&bytes[..n], bytes.len() as u64).unwrap();
        assert_eq!(p.format(), package::FORMAT_HANDOVER);
        let back: Vec<_> = p.handovers().map(|h| (*h.old, *h.new, *h.signature)).collect();
        assert_eq!(back, vec![(ab.old, ab.new, ab.signature), (bc.old, bc.new, bc.signature)]);
        assert_eq!(p.handovers_from(&a.verifying_key().to_bytes()), Some(0..2));
        // Without handovers it's format 1, as before.
        let plain = encode(&c, &[], &items, &[b"MZ".to_vec()]).unwrap();
        assert_eq!(u32::from_le_bytes(plain[12..16].try_into().unwrap()), package::FORMAT);
    }

    #[test]
    fn handover_file_round_trip() {
        let dir = std::env::temp_dir().join(format!("veilpack-handover-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = |n: &str| dir.join(n).to_string_lossy().to_string();
        keygen(&["-o".into(), p("old.key")]).unwrap();
        keygen(&["-o".into(), p("new.key")]).unwrap();
        let new_pub = hex(read_key(&p("new.key")).unwrap().verifying_key().as_bytes());
        // To a key file, and to a public key given in hex.
        handover(&["--key".into(), p("old.key"), "--to".into(), p("new.key"), "--id".into(), "org.example.app".into(), "-o".into(), p("a.vho")]).unwrap();
        handover(&["--key".into(), p("old.key"), "--to".into(), new_pub, "--id".into(), "org.example.app".into(), "-o".into(), p("b.vho")]).unwrap();
        let a = read_handover(&p("a.vho")).unwrap();
        assert_eq!(a, read_handover(&p("b.vho")).unwrap());
        assert_eq!(a.id, "org.example.app");
        // Changed after it was made.
        let text = std::fs::read_to_string(p("a.vho")).unwrap().replace("id=org.example.app", "id=org.example.evil");
        std::fs::write(p("c.vho"), text).unwrap();
        assert!(read_handover(&p("c.vho")).unwrap_err().contains("signature"));
        // Not an ID; the same key.
        assert!(handover(&["--key".into(), p("old.key"), "--to".into(), p("new.key"), "--id".into(), "Org.App".into(), "-o".into(), p("d.vho")]).is_err());
        assert!(handover(&["--key".into(), p("old.key"), "--to".into(), p("old.key"), "--id".into(), "org.example.app".into(), "-o".into(), p("d.vho")]).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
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
