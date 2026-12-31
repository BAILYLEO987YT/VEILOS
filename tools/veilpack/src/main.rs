//! veilpack: makes a linked PE a native VEILOS app (NATIVE_ABI_DESIGN.md §2).
//!
//!   veilpack new TEMPLATE FOLDER APP_ID [NAME]
//!   veilpack build [FOLDER] [--to FOLDER]
//!   veilpack ui [FOLDER | FILE.vsh...] [--png OUT.png] ...
//!   veilpack doctor
//!       What an app's developer uses (sdk/README.md): start an app from a
//!       template, build it into a signed package, check and draw its
//!       window, see whether the tools are there. The rest are the steps
//!       `build` takes, and what keys and updates need.
//!   veilpack pack PROGRAM.exe --manifest veil.toml -o OUT.exe
//!       Checks the program imports nothing but veil.dll (and the app's own
//!       DLLs listed in veil.toml), writes the manifest into a `.veil`
//!       section and marks the program native (Subsystem = 0x5645).
//!   veilpack pack --windows PROGRAM.exe --manifest veil.toml -o OUT.exe
//!       The same for a Windows program that uses the native calls through
//!       the bridge (NATIVE_ABI_DESIGN.md §8): it keeps its Windows
//!       subsystem and its Windows imports; its veil.dll imports are checked
//!       and the manifest says which native calls it may make. Without one,
//!       a Windows program is refused every native call.
//!   veilpack check FILE
//!       Says whether FILE is a valid native app, or a Windows program with
//!       a valid manifest, and prints its manifest and imports. Exits with 1
//!       if it isn't.
//!   veilpack check-dll veil.dll
//!       Checks veil.dll exports exactly the calls in veil_abi (and its
//!       runtime exports).
//!   veilpack keygen -o KEY
//!       Makes a developer key: it signs packages, and an app's updates
//!       must be signed by the key that signed its first install.
//!   veilpack pubkey KEY
//!       Prints a key's public half (and fingerprint): what someone taking
//!       an app over from you sends you for `handover --to`.
//!   veilpack handover --key OLD_KEY --to NEW_KEY|PUBLIC_HEX --id APP_ID -o FILE
//!       The old key hands app APP_ID over to the new one: packages signed
//!       by the new key that carry FILE update the app where the old key is
//!       pinned (NATIVE_ABI_DESIGN.md §11, "Key handover").
//!   veilpack package --key KEY [--handover FILE]... PROGRAM.exe [--file SRC[=DEST]]... [--dir DIR[=DEST]]... -o APP.vpk
//!       Makes a signed package (NATIVE_ABI_DESIGN.md §11) of a packed
//!       program, the UI scripts its manifest names and its own DLLs (all
//!       from the program's folder), and any other files given, with the
//!       handovers that lead from the app's earlier keys to KEY.
//!   veilpack inspect APP.vpk
//!       Checks a package as the kernel will (layout, signature, every
//!       file's hash, the program's manifest) and lists it.
//!   veilpack font [-o mono.font]
//!       Writes the letters the SDK's drawing calls use (sdk/lib/mono.font).
//!   veilpack header [-o veil.h]      veilpack def [-o veil.def]
//!       Writes the C header or the module-definition file (for an import
//!       library: `llvm-lib /def:veil.def /machine:x64 /out:veil.lib`).
//!   veilpack calls [-o calls.md]
//!       Writes the list of every call (sdk/docs/calls.md).
//!
//! Whatever compiled the program, C, C++ or Rust, this is the one step that
//! turns it into a native app.

extern crate alloc;

mod font;
// The kernel's own code, for `ui`: what it doesn't call isn't dead.
#[allow(dead_code, unused)]
mod gfx;
#[allow(dead_code, unused)]
mod gui;
mod package;
mod pe;
mod sdk;
mod ui;
#[allow(dead_code, unused)]
mod vsh;

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::process::ExitCode;

use pe::Pe;
use veil_abi::{ability, manifest, manifest_flags, placement, status, Manifest, ManifestHeader};

const USAGE: &str = "\
usage: veilpack new TEMPLATE FOLDER APP_ID [\"App name\"]     start an app
       veilpack build [FOLDER] [--to FOLDER]                 build it into a package
       veilpack ui [FOLDER | FILE.vsh...] [--png OUT.png]    check and draw its window
       veilpack doctor                                       are the tools here?
   the steps, one by one:
       veilpack pack [--windows] PROGRAM.exe --manifest veil.toml -o OUT.exe
       veilpack check FILE
       veilpack check-dll veil.dll
       veilpack keygen -o KEY
       veilpack pubkey KEY
       veilpack handover --key OLD_KEY --to NEW_KEY|PUBLIC_HEX --id APP_ID -o FILE
       veilpack package --key KEY [--handover FILE]... PROGRAM.exe [--file SRC[=DEST]]... [--dir DIR[=DEST]]... -o APP.vpk
       veilpack inspect APP.vpk
       veilpack font [-o mono.font]
       veilpack header [-o veil.h]
       veilpack def [-o veil.def]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("new") => sdk::new(&args[1..]),
        Some("build") => sdk::build(&args[1..]),
        Some("ui") => ui::command(&args[1..]),
        Some("doctor") => sdk::doctor(&args[1..]),
        Some("font") => font::command(&args[1..]),
        Some("pack") => pack(&args[1..]),
        Some("check") => check(&args[1..]),
        Some("check-dll") => check_dll(&args[1..]),
        Some("keygen") => package::keygen(&args[1..]),
        Some("pubkey") => package::pubkey(&args[1..]),
        Some("handover") => package::handover(&args[1..]),
        Some("package") => package::build(&args[1..]),
        Some("inspect") => package::inspect(&args[1..]),
        Some("header") => write_out(&args[1..], header()),
        Some("def") => write_out(&args[1..], def()),
        Some("calls") => write_out(&args[1..], calls()),
        _ => Err(USAGE.to_string()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("veilpack: {e}");
            ExitCode::FAILURE
        }
    }
}

type Result<T> = std::result::Result<T, String>;

/// `-o FILE` among `args`, else stdout.
fn write_out(args: &[String], text: String) -> Result<()> {
    match args {
        [] => {
            print!("{text}");
            Ok(())
        }
        [o, path] if o == "-o" => std::fs::write(path, text).map_err(|e| format!("{path}: {e}")),
        _ => Err(USAGE.to_string()),
    }
}

fn read_pe(path: &str) -> Result<Pe> {
    let data = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    Pe::parse(data).map_err(|e| format!("{path}: {e}"))
}

// =====================================================================
// -----| pack |-----
// =====================================================================

fn pack(args: &[String]) -> Result<()> {
    let (mut input, mut manifest_path, mut output) = (None, None, None);
    let mut windows = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--windows" => windows = true,
            "--manifest" => manifest_path = it.next(),
            "-o" => output = it.next(),
            _ if input.is_none() && !a.starts_with('-') => input = Some(a),
            _ => return Err(USAGE.to_string()),
        }
    }
    let (Some(input), Some(manifest_path), Some(output)) = (input, manifest_path, output) else {
        return Err(USAGE.to_string());
    };

    let toml_text = std::fs::read_to_string(manifest_path).map_err(|e| format!("{manifest_path}: {e}"))?;
    let app = AppToml::parse(&toml_text).map_err(|e| format!("{manifest_path}: {e}"))?;
    if windows {
        // A Windows program's console comes from its PE subsystem, and its
        // DLLs are found as a Windows program's are.
        if app.console_key {
            return Err(format!("{manifest_path}: `console`: a Windows program has a console if it is a console program (/SUBSYSTEM:CONSOLE); leave it out"));
        }
        if !app.dlls.is_empty() {
            return Err(format!("{manifest_path}: `dlls`: a Windows program finds its DLLs as on Windows; leave it out"));
        }
    }
    let bytes = app.encode()?;
    // Read back exactly as the kernel will.
    Manifest::parse(&bytes).map_err(|e| format!("{manifest_path}: {}", e.describe()))?;

    let mut image = read_pe(input)?;
    if image.is_dll() {
        return Err(format!(
            "{input} is a DLL; veilpack packs programs. A native app's own DLLs aren't packed: \
             ship them in the app's folder, importing only veil.dll and the app's other DLLs"
        ));
    }
    if image.section(&veil_abi::SECTION_NAME).is_some() {
        return Err(format!("{input} already has a .veil section (packed already?)"));
    }
    if image.dir(pe::DIR_SECURITY).map_err(|e| e.to_string())?.1 != 0 {
        return Err(format!("{input} is signed; pack it first, then sign the result"));
    }
    if windows {
        if !is_windows_subsystem(image.subsystem()) {
            return Err(format!(
                "{input}: --windows packs a Windows program (subsystem 2, GUI, or 3, console), not subsystem {:#x}",
                image.subsystem()
            ));
        }
        check_veil_imports(&image).map_err(|e| format!("{input}: {e}"))?;
    } else {
        check_imports(&image, &app.dlls).map_err(|e| format!("{input}: {e}"))?;
    }

    image.add_section(veil_abi::SECTION_NAME, &bytes).map_err(|e| format!("{input}: {e}"))?;
    if !windows {
        image.set_subsystem(veil_abi::SUBSYSTEM_VEIL);
    }
    image.update_checksum();
    std::fs::write(output, &image.data).map_err(|e| format!("{output}: {e}"))?;

    // The result must pass the same check the `check` command does.
    let packed = read_pe(output)?;
    if windows {
        verify_windows(&packed)?;
        println!("{output}: Windows program \"{}\" ({}) with the native bridge, {} bytes of manifest", app.name, app.id, bytes.len());
        if app.abilities & ability::MESH != 0 {
            println!("  note: a Windows program's mesh pieces run on this machine (veil_mesh_submit says VEIL_RUN_LOCALLY)");
        }
    } else {
        verify(&packed, &app.dlls)?;
        println!("{output}: native app \"{}\" ({}), {} bytes of manifest", app.name, app.id, bytes.len());
    }
    Ok(())
}

/// IMAGE_SUBSYSTEM_WINDOWS_GUI or _CUI.
fn is_windows_subsystem(v: u16) -> bool {
    v == 2 || v == 3
}

/// A Windows program's veil.dll imports must be calls this ABI has; its
/// other imports are its business.
fn check_veil_imports(image: &Pe) -> Result<()> {
    let mut problems = Vec::new();
    for imp in image.imports().map_err(|e| e.to_string())? {
        if !imp.dll.eq_ignore_ascii_case(veil_abi::DLL_NAME) {
            continue;
        }
        for name in &imp.names {
            if !known_veil_export(name) {
                problems.push(format!("imports {name} from veil.dll, which ABI {} doesn't have", abi_text(veil_abi::ABI_VERSION)));
            }
        }
    }
    if problems.is_empty() { Ok(()) } else { Err(problems.join("\n  ")) }
}

/// What a Windows program with a manifest needs: a Windows subsystem, a
/// read-only `.veil` section holding a valid manifest, and veil.dll imports
/// that this ABI has.
fn verify_windows(image: &Pe) -> Result<()> {
    if !is_windows_subsystem(image.subsystem()) {
        return Err(format!("not a Windows program (subsystem {:#x})", image.subsystem()));
    }
    let s = image.section(&veil_abi::SECTION_NAME).ok_or("no .veil section: run veilpack pack --windows")?;
    verify_manifest_section(image, s)?;
    check_veil_imports(image)
}

/// Every import must be from veil.dll (a call it has) or one of `own_dlls`.
fn check_imports(image: &Pe, own_dlls: &[String]) -> Result<()> {
    let imports = image.imports().map_err(|e| e.to_string())?;
    let mut problems = Vec::new();
    for imp in &imports {
        let dll = imp.dll.to_ascii_lowercase();
        if imp.delayed {
            // The kernel binds every import at start; a native app has no
            // LoadLibrary for a delay-load helper to call.
            problems.push(format!("delay-loads {}: a native app can't delay-load DLLs (the kernel refuses it)", imp.dll));
        } else if dll == veil_abi::DLL_NAME {
            for name in &imp.names {
                if !known_veil_export(name) {
                    problems.push(format!("imports {name} from veil.dll, which ABI {} doesn't have", abi_text(veil_abi::ABI_VERSION)));
                }
            }
        } else if !own_dlls.iter().any(|d| d.eq_ignore_ascii_case(&imp.dll)) {
            let some: Vec<&str> = imp.names.iter().take(3).map(String::as_str).collect();
            problems.push(format!(
                "imports from {}{} ({}{}): a native app imports only veil.dll and its own DLLs (`dlls` in veil.toml)",
                imp.dll,
                if imp.delayed { " (delay-loaded)" } else { "" },
                some.join(", "),
                if imp.names.len() > 3 { ", ..." } else { "" }
            ));
        }
    }
    if problems.is_empty() { Ok(()) } else { Err(problems.join("\n  ")) }
}

/// A function veil.dll exports in this ABI: a call, a library function, or
/// a runtime export.
fn known_veil_export(name: &str) -> bool {
    veil_abi::find_call(name).is_some()
        || veil_abi::LIBRARY.iter().any(|f| f.export == name)
        || veil_abi::RUNTIME_EXPORTS.contains(&name)
}

fn abi_text(v: u32) -> String {
    format!("{}.{}", v >> 16, v & 0xFFFF)
}

// =====================================================================
// -----| check |-----
// =====================================================================

fn check(args: &[String]) -> Result<()> {
    let [path] = args else { return Err(USAGE.to_string()) };
    let image = read_pe(path)?;
    println!("{path}:");
    let label = match image.subsystem() {
        veil_abi::SUBSYSTEM_VEIL => " (native VEILOS app)",
        2 => " (Windows GUI program)",
        3 => " (Windows console program)",
        _ => "",
    };
    println!("  subsystem {:#06x}{label}", image.subsystem());
    let windows = is_windows_subsystem(image.subsystem());
    for imp in image.imports().map_err(|e| e.to_string())? {
        println!("  imports from {}{}: {}", imp.dll, if imp.delayed { " (delay-loaded)" } else { "" }, imp.names.join(" "));
    }
    // A native exe's exports are its mesh kernels (NATIVE_ABI_DESIGN.md §5)
    // and its cells (§10); a Windows program's run on this machine only (§8).
    if !image.is_dll() && !windows {
        let exports = image.exports().map_err(|e| e.to_string())?;
        if !exports.is_empty() {
            println!("  exports (mesh kernels, cells): {}", exports.join(" "));
        }
    }
    if let Some(s) = image.section(&veil_abi::SECTION_NAME) {
        let data = image.section_data(s).map_err(|e| e.to_string())?;
        match Manifest::parse(data) {
            Ok(m) => print_manifest(&m),
            Err(e) => println!("  manifest: invalid: {}", e.describe()),
        }
    }
    if windows {
        return verify_windows(&image).map(|()| println!("  OK: a Windows program with a valid manifest (native bridge)"));
    }
    verify(&image, &[]).map(|()| println!("  OK: a valid native app"))
}

/// What the kernel will insist on: native subsystem, a valid manifest, and
/// imports, none delay-loaded, only from veil.dll and DLLs that aren't
/// Windows ones. (`own_dlls`
/// lets `pack` accept the app's own DLLs; `check` lists them instead.)
fn verify(image: &Pe, own_dlls: &[String]) -> Result<()> {
    if image.subsystem() != veil_abi::SUBSYSTEM_VEIL {
        return Err("not a native app: its subsystem isn't VEILOS's (0x5645); run veilpack pack".into());
    }
    let s = image.section(&veil_abi::SECTION_NAME).ok_or("not a native app: no .veil section")?;
    verify_manifest_section(image, s)?;
    let mut own: Vec<String> = own_dlls.to_vec();
    if own.is_empty() {
        // Listing only: an app's own DLLs aren't named in the image, so any
        // DLL that isn't a Windows one passes here; the kernel then loads
        // them from the app's folder only, or refuses to start it.
        for imp in image.imports().map_err(|e| e.to_string())? {
            if !imp.dll.eq_ignore_ascii_case(veil_abi::DLL_NAME) && is_windows_dll(&imp.dll) {
                return Err(format!("imports from {}, a Windows system DLL: native apps can't", imp.dll));
            }
            own.push(imp.dll);
        }
    }
    check_imports(image, &own)
}

/// The `.veil` section: read-only data (the program can't rewrite its own
/// grants once loaded, and the manifest is never code), holding a valid
/// manifest for an ABI this veilpack knows.
fn verify_manifest_section(image: &Pe, s: &pe::Section) -> Result<()> {
    const WRITE_OR_EXEC: u32 = pe::SCN_MEM_WRITE | pe::SCN_MEM_EXECUTE | pe::SCN_CNT_CODE;
    if s.characteristics & WRITE_OR_EXEC != 0 {
        return Err(format!(".veil section is writable or executable (characteristics {:#x})", s.characteristics));
    }
    let data = image.section_data(s).map_err(|e| e.to_string())?;
    let m = Manifest::parse(data).map_err(|e| format!("invalid manifest: {}", e.describe()))?;
    if m.header.abi_version > veil_abi::ABI_VERSION {
        return Err(format!("needs ABI {}, newer than this veilpack knows ({})", abi_text(m.header.abi_version), abi_text(veil_abi::ABI_VERSION)));
    }
    Ok(())
}

/// A DLL VEILOS provides for Windows programs (storage/system), which a
/// native app may never import.
fn is_windows_dll(name: &str) -> bool {
    const WINDOWS: &[&str] = &[
        "ntdll.dll", "kernel32.dll", "kernelbase.dll", "user32.dll", "gdi32.dll", "advapi32.dll", "ucrtbase.dll",
        "msvcrt.dll", "vcruntime140.dll", "vcruntime140_1.dll", "shell32.dll", "comctl32.dll", "comdlg32.dll",
        "ws2_32.dll", "opengl32.dll", "d3d9.dll", "d3d11.dll", "dxgi.dll", "winmm.dll", "ole32.dll", "oleaut32.dll",
        "secur32.dll", "sspicli.dll", "bcrypt.dll", "riched20.dll", "msimg32.dll", "dwrite.dll", "dwmapi.dll", "uxtheme.dll",
    ];
    let n = name.to_ascii_lowercase();
    WINDOWS.contains(&n.as_str()) || n.starts_with("api-ms-win-")
}

fn print_manifest(m: &Manifest) {
    println!("  manifest: \"{}\" id {} version {:?}, needs ABI {}", m.name, m.id, m.version, abi_text(m.header.abi_version));
    println!("    abilities (both modes): {}", ability_list(m.header.abilities));
    println!("    Security Mode grants: {}", ability_list(m.header.security_grants));
    println!("    Performance Mode grants: {}", ability_list(m.header.performance_grants));
    let p = placement::NAMES.iter().find(|(v, _)| *v == m.header.placement).map(|(_, n)| *n).unwrap_or("?");
    println!("    placement: {p}");
    if m.header.flags & manifest_flags::NO_CONSOLE != 0 {
        println!("    console: none (console = false)");
    }
    let ui: Vec<&str> = m.ui_scripts().collect();
    if !ui.is_empty() {
        println!("    UI scripts: {}", ui.join(", "));
    }
    let endpoints: Vec<&str> = veil_abi::endpoint::lines(m.endpoints).collect();
    if !endpoints.is_empty() {
        println!("    endpoints: {}", endpoints.join(", "));
    }
}

fn ability_list(set: u64) -> String {
    if set == 0 {
        return "none".into();
    }
    ability::NAMES.iter().filter(|(b, _)| set & b != 0).map(|(_, n)| *n).collect::<Vec<_>>().join(", ")
}

// =====================================================================
// -----| check-dll |-----
// =====================================================================

/// Exports veil.dll has besides the calls and runtime exports: its entry
/// point and the floating-point marker, which Rust exports from a cdylib.
const DLL_EXTRAS: &[&str] = &["VeilDllMain", "_fltused"];

fn check_dll(args: &[String]) -> Result<()> {
    let [path] = args else { return Err(USAGE.to_string()) };
    let image = read_pe(path)?;
    if !image.is_dll() {
        return Err(format!("{path} isn't a DLL"));
    }
    let imports = image.imports().map_err(|e| e.to_string())?;
    if let Some(i) = imports.first() {
        return Err(format!("{path} imports from {}: veil.dll must import nothing", i.dll));
    }
    let have: BTreeSet<String> = image.exports().map_err(|e| e.to_string())?.into_iter().collect();
    let want: BTreeSet<String> = veil_abi::CALLS
        .iter()
        .map(|c| c.export)
        .chain(veil_abi::LIBRARY.iter().map(|f| f.export))
        .chain(veil_abi::RUNTIME_EXPORTS.iter().copied())
        .chain([veil_abi::THREAD_START_EXPORT, veil_abi::MESH_OUTPUT_EXPORT])
        .map(String::from)
        .collect();
    let missing: Vec<&String> = want.difference(&have).collect();
    let extra: Vec<&String> = have.difference(&want).filter(|e| !DLL_EXTRAS.contains(&e.as_str())).collect();
    if !missing.is_empty() || !extra.is_empty() {
        return Err(format!("{path} doesn't match veil_abi: missing {missing:?}, extra {extra:?}"));
    }
    println!(
        "{path}: exports the {} calls and {} library functions of ABI {} and nothing it shouldn't; imports nothing",
        veil_abi::CALLS.len(),
        veil_abi::LIBRARY.len(),
        abi_text(veil_abi::ABI_VERSION)
    );
    Ok(())
}

// =====================================================================
// -----| veil.toml |-----
// =====================================================================

/// What `veil.toml` says, checked.
#[derive(Debug, Default)]
struct AppToml {
    name: String,
    id: String,
    version: String,
    abi: u32,
    abilities: u64,
    security_grants: u64,
    performance_grants: u64,
    placement: u32,
    ui: Vec<String>,
    dlls: Vec<String>,
    /// `veil_abi::manifest_flags` bits.
    flags: u32,
    /// The file has a `console` key (a Windows program's can't).
    console_key: bool,
    /// `endpoints`: the network endpoints perf.flows and sec.endpoints use
    /// (veil_abi::endpoint lines, lowercased).
    endpoints: Vec<String>,
}

fn string_list(v: &toml::Value, key: &str) -> Result<Vec<String>> {
    let arr = v.as_array().ok_or(format!("`{key}` must be a list of strings"))?;
    arr.iter().map(|x| x.as_str().map(String::from).ok_or(format!("`{key}` must be a list of strings"))).collect()
}

fn abilities_of(v: &toml::Value, key: &str) -> Result<u64> {
    let mut set = 0;
    for name in string_list(v, key)? {
        let bit = ability::by_name(&name).ok_or_else(|| {
            let all: Vec<&str> = ability::NAMES.iter().map(|(_, n)| *n).collect();
            format!("`{key}`: unknown ability \"{name}\" (known: {})", all.join(", "))
        })?;
        set |= bit;
    }
    Ok(set)
}

impl AppToml {
    /// The veil.toml in an app's folder.
    fn read(folder: &std::path::Path) -> Result<AppToml> {
        let path = folder.join("veil.toml");
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("{}: {e} (is this an app's folder? `veilpack new` makes one)", path.display()))?;
        AppToml::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    fn parse(text: &str) -> Result<AppToml> {
        let table: toml::Table = text.parse().map_err(|e: toml::de::Error| e.to_string())?;
        let mut app = AppToml { abi: veil_abi::ABI_VERSION, ..Default::default() };
        let mut seen_name = false;
        let mut seen_id = false;
        for (key, v) in &table {
            let s = || v.as_str().map(String::from).ok_or(format!("`{key}` must be a string"));
            match key.as_str() {
                "name" => {
                    app.name = s()?;
                    seen_name = true;
                }
                "id" => {
                    app.id = s()?;
                    seen_id = true;
                }
                "version" => app.version = s()?,
                "abi" => {
                    let t = s()?;
                    let (maj, min) = t.split_once('.').ok_or("`abi` is \"major.minor\", e.g. \"1.0\"")?;
                    let (maj, min): (u32, u32) = (
                        maj.parse().map_err(|_| "`abi`: bad major version")?,
                        min.parse().map_err(|_| "`abi`: bad minor version")?,
                    );
                    if maj > 0xFFFF || min > 0xFFFF {
                        return Err("`abi` is out of range".into());
                    }
                    app.abi = maj << 16 | min;
                    if app.abi > veil_abi::ABI_VERSION {
                        return Err(format!("`abi` {t} is newer than this veilpack knows ({})", abi_text(veil_abi::ABI_VERSION)));
                    }
                }
                "abilities" => app.abilities = abilities_of(v, key)?,
                "placement" => {
                    let t = s()?;
                    app.placement = placement::NAMES
                        .iter()
                        .find(|(_, n)| *n == t)
                        .map(|(p, _)| *p)
                        .ok_or(format!("`placement` is one of default, performance, efficiency, balanced, not \"{t}\""))?;
                }
                "ui" => app.ui = string_list(v, key)?,
                "console" => {
                    let c = v.as_bool().ok_or("`console` must be true or false")?;
                    app.console_key = true;
                    if c {
                        app.flags &= !manifest_flags::NO_CONSOLE;
                    } else {
                        app.flags |= manifest_flags::NO_CONSOLE;
                    }
                }
                "dlls" => app.dlls = string_list(v, key)?,
                "endpoints" => {
                    for e in string_list(v, key)? {
                        // Host names compare without case; the manifest
                        // holds them lowercase, words one space apart.
                        let line = e.split_ascii_whitespace().collect::<Vec<_>>().join(" ").to_ascii_lowercase();
                        veil_abi::endpoint::parse(&line).map_err(|err| format!("`endpoints`: \"{e}\": {}", err.describe()))?;
                        if app.endpoints.contains(&line) {
                            return Err(format!("`endpoints`: \"{e}\" is listed twice"));
                        }
                        app.endpoints.push(line);
                    }
                }
                "mode" => {
                    let modes = v.as_table().ok_or("`mode` must be a table ([mode.security], [mode.performance])")?;
                    for (mode, t) in modes {
                        let t = t.as_table().ok_or(format!("[mode.{mode}] must be a table"))?;
                        let mut grants = 0;
                        for (k, g) in t {
                            match k.as_str() {
                                "grants" => grants = abilities_of(g, &format!("mode.{mode}.grants"))?,
                                _ => return Err(format!("[mode.{mode}]: unknown key `{k}` (only `grants`)")),
                            }
                        }
                        match mode.as_str() {
                            "security" => app.security_grants = grants,
                            "performance" => app.performance_grants = grants,
                            _ => return Err(format!("unknown mode `{mode}` (security or performance)")),
                        }
                    }
                }
                _ => return Err(format!("unknown key `{key}`")),
            }
        }
        if !seen_name || app.name.is_empty() {
            return Err("`name` is required".into());
        }
        if !seen_id {
            return Err("`id` is required (reverse-domain, e.g. \"org.example.app\")".into());
        }
        if !veil_abi::valid_id(&app.id) {
            return Err(format!("`id` \"{}\": use only a-z 0-9 . - _ (at most {} bytes)", app.id, manifest::ID_MAX));
        }
        let misplaced = (app.abilities | app.security_grants) & ability::PERF_GRANTS;
        if misplaced != 0 {
            return Err(format!("{} can only be granted in [mode.performance]", ability_list(misplaced)));
        }
        for (what, len, max) in [
            ("name", app.name.len(), manifest::NAME_MAX),
            ("version", app.version.len(), manifest::VERSION_MAX),
        ] {
            if len > max {
                return Err(format!("`{what}` is longer than {max} bytes"));
            }
        }
        // A kernel before ABI 1.2 refuses a manifest with flags.
        if app.flags != 0 && app.abi < (1 << 16 | 2) {
            return Err("`console = false` needs `abi` 1.2 or later".into());
        }
        if app.ui.iter().any(|u| u.is_empty() || u.contains('\0')) {
            return Err("`ui` entries must be non-empty paths".into());
        }
        // Endpoints mean something only to the two grants, and the grants
        // nothing without endpoints (sec.endpoints would leave the app no
        // network at all: leave out net.connect and net.bind for that).
        let declared = app.abilities | app.security_grants | app.performance_grants;
        let uses = declared & (ability::PERF_FLOWS | ability::SEC_ENDPOINTS);
        if uses != 0 && app.endpoints.is_empty() {
            return Err(format!("{} needs `endpoints`: the hosts and ports the app uses", ability_list(uses)));
        }
        if uses == 0 && !app.endpoints.is_empty() {
            return Err("`endpoints` are used only with perf.flows or sec.endpoints: declare one of them".into());
        }
        if app.endpoints.len() > veil_abi::endpoint::MAX {
            return Err(format!("`endpoints` lists more than {}", veil_abi::endpoint::MAX));
        }
        if !app.endpoints.is_empty() {
            if app.abi < (1 << 16 | 10) {
                return Err("`endpoints` need `abi` 1.10 or later".into());
            }
            app.flags |= manifest_flags::ENDPOINTS;
        }
        Ok(app)
    }

    /// The manifest's bytes ([`ManifestHeader`] then the strings).
    fn encode(&self) -> Result<Vec<u8>> {
        let ui = self.ui.join("\0");
        if ui.len() > manifest::UI_MAX {
            return Err(format!("`ui` lists more than {} bytes of paths", manifest::UI_MAX));
        }
        let endpoints = self.endpoints.join("\0");
        if endpoints.len() > veil_abi::endpoint::TEXT_MAX {
            return Err(format!("`endpoints` are more than {} bytes", veil_abi::endpoint::TEXT_MAX));
        }
        // The strings start after the header, and its extension if any.
        let start = if self.flags & manifest_flags::ENDPOINTS != 0 { manifest::EXTENDED_SIZE } else { manifest::HEADER_SIZE };
        let mut h = ManifestHeader {
            magic: manifest::MAGIC,
            abi_version: self.abi,
            abilities: self.abilities,
            security_grants: self.security_grants,
            performance_grants: self.performance_grants,
            placement: self.placement,
            flags: self.flags,
            ..Default::default()
        };
        let mut body = Vec::new();
        let mut put = |s: &str| {
            let off = (start + body.len()) as u32;
            body.extend_from_slice(s.as_bytes());
            (if s.is_empty() { 0 } else { off }, s.len() as u32)
        };
        (h.name_off, h.name_len) = put(&self.name);
        (h.id_off, h.id_len) = put(&self.id);
        (h.version_off, h.version_len) = put(&self.version);
        (h.ui_off, h.ui_len) = put(&ui);
        let (endpoints_off, endpoints_len) = put(&endpoints);
        h.total_size = (start + body.len()) as u32;
        if h.total_size as usize > manifest::MAX_SIZE {
            return Err(format!("the manifest is bigger than {} bytes", manifest::MAX_SIZE));
        }
        let mut out = h.to_bytes().to_vec();
        if start == manifest::EXTENDED_SIZE {
            out.extend_from_slice(&veil_abi::ManifestExtension { endpoints_off, endpoints_len }.to_bytes());
        }
        out.extend_from_slice(&body);
        Ok(out)
    }
}

// =====================================================================
// -----| veil.h and veil.def |-----
// =====================================================================

/// sdk/docs/calls.md: every call, by subject.
fn calls() -> String {
    // The subjects in the order they are wanted. A new area without a line
    // here fails `header_and_def_list_every_call`.
    use veil_abi::area;
    const SUBJECTS: &[(u64, &str)] = &[
        (area::UI, "Windows"),
        (area::FILE, "Files"),
        (area::PROCESS, "The app and its memory"),
        (area::SYSTEM, "The system, time and messages"),
        (area::THREAD, "Threads and crews"),
        (area::SYNC, "Waiting and waking"),
        (area::NET, "The network"),
        (area::MESH, "The mesh"),
        (area::HW, "Hardware"),
        (area::MODE, "Security and Performance Mode"),
        (area::ABILITY, "Abilities"),
        (area::SOUND, "Sound"),
        (area::RING, "Rings"),
        (area::CELL, "Cells"),
    ];
    let mut t = format!(
        "\
# Every call

What VEILOS does for a Native app, ABI {}.{}. These are the functions of
[`veil.h`](../include/veil.h) and of `veil::ffi` in Rust; the header has the structures
and constants they use. Most apps need few of them directly: the short forms in
[`veil_app.h`](../include/veil_app.h) and the [`veil` crate](rust.md) come first.

`VeilStatus` is 0 or more for success and [below 0 for an error](troubleshooting.md#status-codes).
Strings are UTF-8 with a length, not ended by a zero. Times are milliseconds;
`VEIL_WAIT_FOREVER` waits without end.

Made by `veilpack calls` from `win32/veil_abi`; don't edit it.
",
        veil_abi::ABI_VERSION >> 16,
        veil_abi::ABI_VERSION & 0xffff
    );
    let entry = |t: &mut String, ret: &str, export: &str, params: &str, doc: &str| {
        let _ = write!(t, "\n### `{export}`\n\n```c\n{ret} {export}({params});\n```\n\n");
        for line in doc.lines() {
            // Bare < and * would be read as Markdown.
            let _ = writeln!(t, "{}", line.trim().replace('<', "\\<"));
        }
    };
    for (area, title) in SUBJECTS {
        let _ = write!(t, "\n## {title}\n");
        for c in veil_abi::CALLS.iter().filter(|c| (c.number - veil_abi::VEIL_BASE) & !0xff == *area) {
            entry(&mut t, c.ret, c.export, c.params, c.doc);
        }
        // The library's functions go with the calls they build on.
        for f in veil_abi::LIBRARY {
            let home = if f.export.starts_with("veil_voice_") { area::SOUND } else { area::THREAD };
            if *area == home {
                entry(&mut t, f.ret, f.export, f.params, f.doc);
            }
        }
    }
    t
}

fn header() -> String {
    let mut h = String::new();
    let v = veil_abi::ABI_VERSION;
    let _ = write!(
        h,
        "\
/* veil.h: the native VEILOS app interface (NATIVE_ABI_DESIGN.md), ABI {abi}.
 *
 * GENERATED by `veilpack header` from win32/veil_abi; don't edit by hand.
 *
 * Link with veil.lib (or any import library for veil.dll), /NODEFAULTLIB and
 * /ENTRY:veil_start, then run `veilpack pack` on the program. One source file
 * says VEIL_APP_MAIN(your_main) to define the entry point.
 */
#ifndef VEIL_H
#define VEIL_H

#include <stdint.h>

#ifdef __cplusplus
extern \"C\" {{
#endif

#if defined(_WIN32)
#define VEIL_IMPORT __declspec(dllimport)
#else
#define VEIL_IMPORT
#endif

/* A call's result: 0 or more is success, less than 0 a VEIL_* error. */
typedef int64_t VeilStatus;
/* An open file, a thread or a crew. 0 is never a handle. */
typedef uint64_t VeilHandle;

/* The ABI version this header describes: major << 16 | minor. */
#define VEIL_ABI_VERSION 0x{v:x}u

",
        abi = abi_text(v)
    );
    for &s in status::ALL {
        let _ = writeln!(h, "#define {} ((VeilStatus){})", status::name(s), s);
    }
    h.push('\n');
    let _ = writeln!(h, "#define VEIL_VAULT_PREFIX \"{}\"", veil_abi::VAULT_PREFIX);
    for (name, value) in veil_abi::C_CONSTANTS {
        let _ = writeln!(h, "#define {name} {value}u");
    }
    h.push('\n');
    // The abilities, as veil_mode_get and VEIL_MODE_CHANGED report them
    // ("files.read": VEIL_ABILITY_FILES_READ).
    for (bit, name) in veil_abi::ability::NAMES {
        let c: String = name.chars().map(|c| if c == '.' { '_' } else { c.to_ascii_uppercase() }).collect();
        let _ = writeln!(h, "#define VEIL_ABILITY_{c} 0x{bit:x}ull");
    }
    h.push('\n');
    h.push_str(veil_abi::C_TYPES);
    h.push_str("\n/* Call numbers, for veil_sys_has. */\n");
    for c in veil_abi::CALLS {
        let _ = writeln!(h, "#define VEIL_CALL_{} 0x{:x}ull", c.export.trim_start_matches("veil_").to_ascii_uppercase(), c.number);
    }
    h.push('\n');
    for c in veil_abi::CALLS {
        h.push_str("/*");
        for line in c.doc.lines() {
            let _ = write!(h, "\n *{line}");
        }
        h.push_str("\n */\n");
        let _ = writeln!(h, "VEIL_IMPORT {} {}({});\n", c.ret, c.export, c.params);
    }
    h.push_str("/* ----- The crew runtime and voices: in veil.dll, no system call of their own ----- */\n\n");
    for f in veil_abi::LIBRARY {
        h.push_str("/*");
        for line in f.doc.lines() {
            let _ = write!(h, "\n *{line}");
        }
        h.push_str("\n */\n");
        let _ = writeln!(h, "VEIL_IMPORT {} {}({});\n", f.ret, f.export, f.params);
    }
    h.push_str(
        "\
/* The entry point: put VEIL_APP_MAIN(main_function) in one source file, with
 * `int main_function(void)`. It also defines _fltused, which compilers
 * reference when a program uses floating point and which a C runtime would
 * otherwise provide. */
#ifdef __cplusplus
#define VEIL_EXTERN_C extern \"C\"
#else
#define VEIL_EXTERN_C
#endif
#define VEIL_APP_MAIN(fn) \\
    VEIL_EXTERN_C int _fltused = 0; \\
    VEIL_EXTERN_C void veil_start(void) { veil_exit(fn()); for (;;) {} }

#ifdef __cplusplus
}
#endif

#endif /* VEIL_H */
",
    );
    h
}

fn def() -> String {
    let mut d = String::from("; veil.def: GENERATED by `veilpack def` from win32/veil_abi; don't edit by hand.\nLIBRARY veil.dll\nEXPORTS\n");
    for c in veil_abi::CALLS {
        let _ = writeln!(d, "    {}", c.export);
    }
    for f in veil_abi::LIBRARY {
        let _ = writeln!(d, "    {}", f.export);
    }
    for r in veil_abi::RUNTIME_EXPORTS {
        let _ = writeln!(d, "    {r}");
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
name = "Hello"
id = "org.example.hello"
version = "1.0"
abi = "1.0"
abilities = ["files.read", "crew"]
placement = "efficiency"
ui = ["ui.vsh"]
dlls = ["mylib.dll"]
[mode.performance]
grants = ["perf.writeback"]
[mode.security]
grants = ["sec.drop"]
"#;

    #[test]
    fn endpoints_round_trip() {
        let text = r#"
name = "Net"
id = "org.example.net"
abi = "1.10"
abilities = ["net.connect"]
endpoints = ["TCP  Example.COM:443", "udp 10.0.2.0/24:any", "listen tcp 8080"]
[mode.performance]
grants = ["perf.flows"]
[mode.security]
grants = ["sec.endpoints"]
"#;
        let app = AppToml::parse(text).unwrap();
        let bytes = app.encode().unwrap();
        let m = Manifest::parse(&bytes).unwrap();
        assert_eq!(m.header.flags & manifest_flags::ENDPOINTS, manifest_flags::ENDPOINTS);
        assert_eq!(veil_abi::endpoint::lines(m.endpoints).collect::<Vec<_>>(), ["tcp example.com:443", "udp 10.0.2.0/24:any", "listen tcp 8080"]);
        assert_eq!(m.name, "Net");
        assert_eq!(m.endpoints().count(), 3);

        // Too old an ABI, no grant, a grant with none, a bad line.
        assert!(AppToml::parse(&text.replace("\"1.10\"", "\"1.9\"")).is_err());
        assert!(AppToml::parse(&text.replace("perf.flows", "perf.memory").replace("sec.endpoints", "sec.drop")).is_err());
        assert!(AppToml::parse(&text.replace("endpoints = [", "endpoints2 = [")).is_err());
        assert!(AppToml::parse(&text.replace("8080", "0")).is_err());
        // Without endpoints the manifest is as before (no extension).
        let plain = AppToml::parse(SAMPLE).unwrap().encode().unwrap();
        assert_eq!(Manifest::parse(&plain).unwrap().header.flags & manifest_flags::ENDPOINTS, 0);
    }

    #[test]
    fn toml_to_manifest_round_trip() {
        let app = AppToml::parse(SAMPLE).unwrap();
        let bytes = app.encode().unwrap();
        let m = Manifest::parse(&bytes).unwrap();
        assert_eq!(m.name, "Hello");
        assert_eq!(m.id, "org.example.hello");
        assert_eq!(m.version, "1.0");
        assert_eq!(m.header.abilities, ability::FILES_READ | ability::CREW);
        assert_eq!(m.header.performance_grants, ability::PERF_WRITEBACK);
        assert_eq!(m.header.security_grants, ability::SEC_DROP);
        assert_eq!(m.header.placement, placement::EFFICIENCY);
        assert_eq!(m.ui_scripts().collect::<Vec<_>>(), ["ui.vsh"]);
        assert_eq!(app.dlls, ["mylib.dll"]);
        assert_eq!(m.header.flags, 0);
    }

    #[test]
    fn console_false_sets_the_flag() {
        let app = AppToml::parse("name = \"A\"\nid = \"a.b\"\nconsole = false").unwrap();
        let m_bytes = app.encode().unwrap();
        let m = Manifest::parse(&m_bytes).unwrap();
        assert_eq!(m.header.flags, manifest_flags::NO_CONSOLE);
        let app = AppToml::parse("name = \"A\"\nid = \"a.b\"\nconsole = true").unwrap();
        assert_eq!(app.flags, 0);
    }

    #[test]
    fn toml_refusals() {
        let bad = |extra: &str| AppToml::parse(&format!("name = \"A\"\nid = \"a.b\"\n{extra}")).unwrap_err();
        assert!(bad("abilities = [\"files.everything\"]").contains("unknown ability"));
        assert!(bad("abilities = [\"perf.cores\"]").contains("only be granted in [mode.performance]"));
        assert!(bad("[mode.security]\ngrants = [\"perf.cores\"]").contains("[mode.performance]"));
        assert!(bad("colour = \"red\"").contains("unknown key"));
        assert!(bad("abi = \"9.0\"").contains("newer"));
        assert!(bad("placement = \"fast\"").contains("placement"));
        assert!(bad("console = \"no\"").contains("true or false"));
        assert!(bad("abi = \"1.1\"\nconsole = false").contains("1.2"));
        assert!(AppToml::parse("name = \"A\"\nid = \"Not Valid\"").unwrap_err().contains("id"));
        assert!(AppToml::parse("id = \"a.b\"").unwrap_err().contains("name"));
    }

    #[test]
    fn header_and_def_list_every_call() {
        let h = header();
        let d = def();
        let list = calls();
        for c in veil_abi::CALLS {
            assert!(h.contains(&format!(" {}(", c.export)), "{}", c.export);
            assert!(d.contains(&format!("    {}\n", c.export)), "{}", c.export);
            assert!(list.contains(&format!("### `{}`\n", c.export)), "{}", c.export);
        }
        for f in veil_abi::LIBRARY {
            assert!(h.contains(&format!(" {}(", f.export)), "{}", f.export);
            assert!(d.contains(&format!("    {}\n", f.export)), "{}", f.export);
        }
        assert!(d.contains("__chkstk"));
    }

    /// The generated files in the repository are what veilpack makes today.
    #[test]
    fn the_sdk_is_up_to_date() {
        let sdk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk");
        for (file, now, how) in [("include/veil.h", header(), "header"), ("lib/veil.def", def(), "def"), ("docs/calls.md", calls(), "calls")] {
            let text = std::fs::read_to_string(sdk.join(file)).unwrap().replace("\r\n", "\n");
            assert!(text == now, "sdk/{file} is out of date: veilpack {how} -o sdk/{file}");
        }
    }
}
