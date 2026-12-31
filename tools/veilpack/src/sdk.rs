//! `veilpack new`, `build` and `doctor`: from nothing to a package with one
//! program, the same on Linux and in a Windows terminal (no shell script, no
//! Git Bash). sdk/README.md is the guide.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::{package, ui, AppToml, Result};

/// The templates: name, folder under sdk/templates, what it is.
const TEMPLATES: &[(&str, &str, &str)] = &[
    ("c", "c", "a window with buttons and a saved counter, in C"),
    ("rust", "rust", "the same in Rust"),
    ("game-c", "game-c", "a small arcade game drawn into a canvas, in C"),
    ("game-rust", "game-rust", "the same game in Rust"),
    ("editor-c", "editor-c", "a text editor with files and coloured code, in C"),
];

/// How many of a compiler's errors are shown; the rest are in a file.
const ERRORS_SHOWN: usize = 5;

fn new_usage() -> String {
    let mut s = String::from("usage: veilpack new TEMPLATE FOLDER APP_ID [\"App name\"]\n  APP_ID: reverse-domain, a-z 0-9 . - _ only (e.g. org.example.notes)\n  TEMPLATE:");
    for (name, _, what) in TEMPLATES {
        s += &format!("\n    {name:<10} {what}");
    }
    s
}

/// A path as the user and Cargo.toml take it: `/`, and no `\\?\` in front.
fn shown(p: &Path) -> String {
    p.to_string_lossy().trim_start_matches(r"\\?\").replace('\\', "/")
}

/// The SDK folder (the one with include/veil.h): VEIL_SDK, or `sdk` beside
/// this program or in a folder above it (the SDK download, a repository).
fn sdk() -> Result<PathBuf> {
    let is_sdk = |p: &Path| p.join("include/veil.h").is_file();
    if let Some(p) = std::env::var_os("VEIL_SDK").map(PathBuf::from) {
        if is_sdk(&p) {
            return Ok(p);
        }
        return Err(format!("VEIL_SDK is {}, which has no include/veil.h: set it to the SDK's `sdk` folder, or unset it", p.display()));
    }
    let exe = std::env::current_exe().and_then(|e| e.canonicalize()).map_err(|e| e.to_string())?;
    exe.ancestors()
        .skip(1)
        .map(|a| a.join("sdk"))
        .find(|p| is_sdk(p))
        .map(|p| PathBuf::from(shown(&p)))
        .ok_or(format!("no SDK near {}: keep veilpack in the folder it came in, or set VEIL_SDK to the `sdk` folder", exe.display()))
}

/// A program's file name for an app ID: its last part.
fn program_of(id: &str) -> String {
    let last = id.rsplit('.').next().unwrap_or(id);
    let name: String = last.chars().map(|c| if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' { c } else { '_' }).collect();
    if name.starts_with(|c: char| c.is_ascii_lowercase()) { name } else { format!("app_{name}") }
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    for entry in std::fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        if ["build", "target", "Cargo.lock"].iter().any(|n| name == *n) {
            continue;
        }
        let (src, dest) = (entry.path(), to.join(&name));
        if src.is_dir() {
            copy_dir(&src, &dest)?;
        } else {
            std::fs::copy(&src, &dest).map_err(|e| format!("{}: {e}", src.display()))?;
        }
    }
    Ok(())
}

/// Rewrites `file`, each line through `f` (None: unchanged).
fn edit(file: &Path, f: impl Fn(&str) -> Option<String>) -> Result<()> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let out: String = text.lines().map(|l| f(l).unwrap_or(l.to_string()) + "\n").collect();
    std::fs::write(file, out).map_err(|e| format!("{}: {e}", file.display()))
}

/// `veilpack new ...`.
pub fn new(args: &[String]) -> Result<()> {
    let [template, folder, id, rest @ ..] = args else { return Err(new_usage()) };
    let name = match rest {
        [] => id,
        [n] => n,
        _ => return Err(format!("the app's name is one argument: put it in quotes\n{}", new_usage())),
    };
    let Some((_, dir, _)) = TEMPLATES.iter().find(|t| t.0 == template) else {
        return Err(format!("no template \"{template}\"\n{}", new_usage()));
    };
    if !veil_abi::valid_id(id) {
        return Err(format!("\"{id}\" can't be an app ID: use only a-z 0-9 . - _, like org.example.notes"));
    }
    if name.contains(['"', '\\']) {
        return Err("the app's name can't hold \" or \\".into());
    }
    let dest = Path::new(folder);
    if dest.exists() {
        return Err(format!("{folder} exists already"));
    }
    let sdk = sdk()?;
    copy_dir(&sdk.join("templates").join(dir), dest)?;
    let guide = sdk.join("templates/AGENTS.md");
    let text = std::fs::read_to_string(&guide).map_err(|e| format!("{}: {e}", guide.display()))?;
    std::fs::write(dest.join("AGENTS.md"), text.replace("{SDK}", &shown(&sdk))).map_err(|e| e.to_string())?;
    edit(&dest.join("veil.toml"), |l| match l {
        _ if l.starts_with("name = ") => Some(format!("name = \"{name}\"")),
        _ if l.starts_with("id = ") => Some(format!("id = \"{id}\"")),
        _ => None,
    })?;
    let program = program_of(id);
    if dest.join("Cargo.toml").exists() {
        edit(&dest.join("Cargo.toml"), |l| match l {
            _ if l.starts_with("name = ") => Some(format!("name = \"{program}\"")),
            _ if l.starts_with("veil = ") => Some(format!("veil = {{ path = \"{}/veil\" }}", shown(&sdk))),
            _ => None,
        })?;
    }
    println!("{folder}: a new app, \"{name}\" ({id}), program {program}.exe.");
    println!("Build it:              veilpack build {folder}");
    println!("Check and see its UI:  veilpack ui {folder} --png window.png");
    println!("The guide:             {}/README.md", shown(&sdk));
    Ok(())
}

// =====================================================================
// -----| build |-----
// =====================================================================

/// Where the developer key is: VEIL_KEY, or ~/.veilos/developer.key.
fn key_path() -> Result<PathBuf> {
    if let Some(k) = std::env::var_os("VEIL_KEY") {
        return Ok(k.into());
    }
    let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let home = std::env::var_os(home).ok_or(format!("{home} isn't set: set VEIL_KEY to your developer key's file"))?;
    Ok(PathBuf::from(home).join(".veilos").join("developer.key"))
}

/// An LLVM program: in LLVM_BIN, where LLVM's Windows installer puts it, or
/// on the PATH.
fn llvm(name: &str) -> Result<PathBuf> {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let mut dirs: Vec<PathBuf> = std::env::var_os("LLVM_BIN").map(PathBuf::from).into_iter().collect();
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    if let Some(p) = std::env::var_os("ProgramFiles") {
        dirs.push(PathBuf::from(p).join("LLVM").join("bin"));
    }
    dirs.iter().map(|d| d.join(&file)).find(|p| p.is_file()).ok_or(format!(
        "{name} wasn't found. C and C++ apps need LLVM.\n  Windows: winget install LLVM.LLVM\n  Debian, Ubuntu: sudo apt install clang lld\n  Or set LLVM_BIN to the folder that has {file}"
    ))
}

/// Files under `dir` (relative to `root`, `/`-separated) that `want` takes;
/// not in build, target, assets or a folder whose name starts with `.`.
fn files(root: &Path, dir: &Path, want: &dyn Fn(&str) -> bool, out: &mut Vec<String>) -> Result<()> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    entries.sort();
    for p in entries {
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if p.is_dir() {
            if !name.starts_with('.') && !["build", "target", "assets"].contains(&name.as_str()) {
                files(root, &p, want, out)?;
            }
        } else if want(&name.to_ascii_lowercase()) {
            out.push(shown(p.strip_prefix(root).unwrap_or(&p)));
        }
    }
    Ok(())
}

/// What to do about an error the compiler or linker printed, where the cause
/// is that a native app has no operating system library.
fn hint(line: &str) -> Option<String> {
    let quoted = |after: &str| line.split(after).nth(1).and_then(|r| r.split('\'').next()).map(str::to_string);
    if line.contains("file not found") {
        let h = quoted("error: '")?;
        return Some(format!(
            "There is no <{h}>. A native app has veil.h, veil_app.h, the C headers in sdk/include/libc (stdio, stdlib, string, math, ctype, assert) and the compiler's own (stdint, stddef, stdbool, stdarg, limits, float, immintrin); no Windows, POSIX or C++ library headers. sdk/docs/c-and-cpp.md"
        ));
    }
    if let Some(s) = line.split("undefined symbol: ").nth(1) {
        return Some(format!(
            "Nothing defines {}. If it is your function, is its .c file in this folder, and in C++ is it declared the same everywhere? If it is a library's, native apps don't have it: sdk/docs/limits.md",
            s.trim()
        ));
    }
    if line.contains("can't find crate for `std`") || (line.contains("`std`") && line.contains("E0433")) || line.contains("unresolved import `std") {
        return Some("A native app is #![no_std]: use core::, alloc:: (String, Vec, Box, format!) and the veil crate (veil::fs, veil::ui, veil::thread...) in place of std::. A crate you depend on must be no_std too (default-features = false). sdk/docs/rust.md".into());
    }
    if ["println", "print", "eprintln", "dbg"].iter().any(|m| line.contains(&format!("cannot find macro `{m}`"))) {
        return Some("Use veil::println! (sdk/docs/rust.md).".into());
    }
    if ["vec", "format"].iter().any(|m| line.contains(&format!("cannot find macro `{m}`"))) {
        return Some("Add `extern crate alloc;` and `use alloc::{format, vec, vec::Vec, string::String};`.".into());
    }
    None
}

/// Runs a compiler in `dir`, showing its first few errors as they come and
/// keeping all of what it said in `log`.
fn compile(mut cmd: Command, dir: &Path, log: &Path) -> Result<()> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd
        .current_dir(dir)
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{program} didn't start: {e}"))?;
    let (mut all, mut errors, mut hints) = (String::new(), 0, Vec::new());
    if let Some(err) = child.stderr.take() {
        for line in BufReader::new(err).split(b'\n') {
            let bytes = line.map_err(|e| e.to_string())?;
            let line = String::from_utf8_lossy(&bytes).trim_end().to_string();
            // Not the compiler's closing count ("5 errors generated.").
            if line.contains("error: ") || line.starts_with("error[") {
                errors += 1;
            }
            if errors <= ERRORS_SHOWN {
                eprintln!("{line}");
            }
            if let Some(h) = hint(&line) {
                if !hints.contains(&h) {
                    hints.push(h);
                }
            }
            all += &line;
            all.push('\n');
        }
    }
    let ok = child.wait().map_err(|e| e.to_string())?.success();
    if ok {
        return Ok(());
    }
    let _ = std::fs::write(log, &all);
    let mut msg = String::from("the program didn't compile. Fix the first error above, then build again: later ones often come from it.");
    if errors > ERRORS_SHOWN {
        msg += &format!("\n  Only the first {ERRORS_SHOWN} errors are shown; everything is in {}", shown(log));
    }
    for h in hints.iter().take(3) {
        msg += &format!("\n  hint: {h}");
    }
    Err(msg)
}

/// Compile and link the C and C++ files in `folder`; the linked program.
fn build_c(folder: &Path, sdk: &Path, program: &str, release: bool) -> Result<PathBuf> {
    let (clang, link) = (llvm("clang")?, llvm("lld-link")?);
    let mut sources = Vec::new();
    files(folder, folder, &|n| [".c", ".cpp", ".cc"].iter().any(|e| n.ends_with(e)), &mut sources)?;
    if sources.is_empty() {
        return Err(format!("{}: no .c or .cpp files, and no Cargo.toml", folder.display()));
    }
    let build = folder.join("build");
    let obj = build.join("obj");
    std::fs::create_dir_all(&obj).map_err(|e| format!("{}: {e}", obj.display()))?;
    let log = build.join("errors.txt");
    let cxx = sources.iter().any(|s| !s.ends_with(".c"));
    // (source, a name for its object, the SDK's own?)
    let mut units: Vec<(PathBuf, String, bool)> = sources.iter().map(|s| (PathBuf::from(s), s.replace('/', "_"), false)).collect();
    for f in ["veil_libc.c", "veil_app.c", "veil_text.c", "veil_sound.c"] {
        units.push((sdk.join("lib").join(f), f.into(), true));
    }
    if cxx {
        units.push((sdk.join("lib/veil_cxx.cpp"), "veil_cxx.cpp".into(), true));
    }
    let (mut objects, mut library) = (Vec::new(), Vec::new());
    for (src, name, own) in units {
        let out = obj.join(if own { format!("sdk_{name}.obj") } else { format!("{name}.obj") });
        let mut cmd = Command::new(&clang);
        cmd.args(["--target=x86_64-pc-windows-msvc", "-ffreestanding", "-fno-stack-protector", "-fno-builtin", "-nostdlibinc"]);
        cmd.args(["-ffunction-sections", "-fdata-sections", "-Wall", "-ferror-limit=40", "-fno-color-diagnostics"]);
        // The SDK's own code is the same either way.
        cmd.arg(if release || own { "-O2" } else { "-O1" });
        if !name.ends_with(".c") {
            cmd.args(["-std=c++20", "-fno-exceptions", "-fno-rtti", "-fno-threadsafe-statics"]);
        }
        cmd.arg("-I.");
        for d in ["include", "src"] {
            if folder.join(d).is_dir() {
                cmd.arg(format!("-I{d}"));
            }
        }
        cmd.arg(format!("-I{}", shown(&sdk.join("include")))).arg(format!("-I{}", shown(&sdk.join("include/libc"))));
        // For .incbin of the font.
        cmd.arg(format!("-I{}", shown(&sdk.join("lib"))));
        cmd.arg("-c").arg(&src).arg("-o").arg(&out);
        compile(cmd, folder, &log)?;
        if own { library.push(out) } else { objects.push(out) }
    }
    let linked = build.join(format!("{program}.linked.exe"));
    let mut cmd = Command::new(link);
    cmd.args(["-nologo", "-Brepro", "-nodefaultlib", "-entry:veil_start", "-subsystem:console", "-opt:ref"]);
    // The SDK's own only where something needs them, as from a .lib.
    cmd.args(&objects).arg("-start-lib").args(&library).arg("-end-lib").arg(sdk.join("lib/veil.lib"));
    cmd.arg(format!("-out:{}", linked.display()));
    compile(cmd, folder, &log)?;
    Ok(linked)
}

/// `cargo build --release` in `folder`; the linked program.
fn build_rust(folder: &Path, sdk: &Path) -> Result<PathBuf> {
    let file = folder.join("Cargo.toml");
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let cargo: toml::Table = text.parse().map_err(|e: toml::de::Error| format!("{}: {e}", file.display()))?;
    // The path to the crate is this computer's: the SDK may have moved.
    let path = cargo.get("dependencies").and_then(|d| d.get("veil")).and_then(|v| v.get("path")).and_then(|p| p.as_str());
    match path {
        Some(p) if folder.join(p).join("Cargo.toml").is_file() => {}
        Some(p) => {
            return Err(format!(
                "{}: the SDK's Rust crate isn't at {p} on this computer. Change that line to\n  veil = {{ path = \"{}/veil\" }}",
                file.display(),
                shown(sdk)
            ))
        }
        None => return Err(format!("{}: [dependencies] needs\n  veil = {{ path = \"{}/veil\" }}", file.display(), shown(sdk))),
    }
    let bin = cargo.get("bin").and_then(|b| b.as_array()).and_then(|b| b.first()).and_then(|b| b.get("name"));
    let name = bin
        .or_else(|| cargo.get("package").and_then(|p| p.get("name")))
        .and_then(|n| n.as_str())
        .ok_or(format!("{}: [package] has no name", file.display()))?;
    if !folder.join(".cargo/config.toml").is_file() {
        return Err(format!("{}: .cargo/config.toml is missing (it says how a native app is linked): copy it from {}/templates/rust", folder.display(), shown(sdk)));
    }
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "--release", "--color", "never"]);
    // Set when veilpack itself was started by cargo or rustup: the app's own
    // rust-toolchain.toml says which toolchain builds it.
    cmd.env_remove("RUSTUP_TOOLCHAIN").env_remove("CARGO").env_remove("RUSTC");
    compile(cmd, folder, &folder.join("build").join("errors.txt")).map_err(|e| {
        if e.contains("didn't start") {
            format!("{e}\n  Rust apps need Rust: install it from https://rustup.rs")
        } else {
            e
        }
    })?;
    let out = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or(folder.join("target"));
    Ok(out.join("x86_64-pc-windows-msvc/release").join(format!("{name}.exe")))
}

const BUILD_USAGE: &str = "\
usage: veilpack build [FOLDER] [--to FOLDER]... [--debug]
  FOLDER       the app's folder (with veil.toml); default: this one
  --to FOLDER  also copy the package there (e.g. VEILOS's `shared` folder, a USB stick)
  --debug      C and C++: quicker to compile, less optimised";

/// `veilpack build ...`.
pub fn build(args: &[String]) -> Result<()> {
    let (mut folder, mut to, mut release) = (None, Vec::new(), true);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--to" => to.push(PathBuf::from(it.next().ok_or(BUILD_USAGE)?)),
            "--debug" => release = false,
            _ if folder.is_none() && !a.starts_with('-') => folder = Some(PathBuf::from(a)),
            _ => return Err(BUILD_USAGE.into()),
        }
    }
    let folder = folder.unwrap_or(".".into());
    let toml = AppToml::read(&folder)?;
    let full = folder.canonicalize().map_err(|e| format!("{}: {e}", folder.display()))?;
    let full = PathBuf::from(shown(&full));
    let sdk = sdk()?;
    if let Some(t) = to.iter().find(|t| !t.is_dir()) {
        return Err(format!("--to {}: no such folder", t.display()));
    }

    // 1. The window's scripts: cheap, and the kernel would only say so later.
    if !toml.ui.is_empty() {
        println!("Checking {}", toml.ui.join(", "));
        let r = ui::check_app(&full, &toml)?;
        for w in &r.warnings {
            eprintln!("warning: {w}");
        }
        for c in &r.clicks {
            eprintln!("warning: with the variables' first values, {c}");
        }
        if !r.errors.is_empty() {
            return Err(format!("{} problem(s) in the window's scripts:\n{}", r.errors.len(), r.errors.join("\n")));
        }
    }

    // 2. The program.
    let build = full.join("build");
    let app = build.join("app");
    if app.exists() {
        std::fs::remove_dir_all(&app).map_err(|e| format!("{}: {e}", app.display()))?;
    }
    std::fs::create_dir_all(&app).map_err(|e| format!("{}: {e}", app.display()))?;
    let _ = std::fs::remove_file(build.join("errors.txt"));
    println!("Compiling");
    let (program, linked) = if full.join("Cargo.toml").is_file() {
        let linked = build_rust(&full, &sdk)?;
        (linked.file_stem().unwrap_or_default().to_string_lossy().into_owned(), linked)
    } else {
        let program = program_of(&toml.id);
        let linked = build_c(&full, &sdk, &program, release)?;
        (program, linked)
    };
    let exe = app.join(format!("{program}.exe"));
    let s = |p: &Path| p.to_string_lossy().into_owned();
    crate::pack(&[s(&linked), "--manifest".into(), s(&full.join("veil.toml")), "-o".into(), s(&exe)])?;

    // 3. What goes with it: every VSH script (one may import another), its
    //    DLLs, and assets/.
    let mut extra = Vec::new();
    let mut with = Vec::new();
    files(&full, &full, &|n| n.ends_with(".vsh"), &mut with)?;
    let named = |f: &String| toml.ui.iter().any(|u| u.trim_start_matches("./") == f);
    for f in &with {
        if !named(f) {
            extra.extend(["--file".to_string(), format!("{}={f}", s(&app.join(f)))]);
        }
    }
    with.extend(toml.dlls.iter().cloned());
    for f in &with {
        let dest = app.join(f);
        if let Some(d) = dest.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        std::fs::copy(full.join(f), &dest).map_err(|e| format!("{f}: {e}"))?;
    }
    if full.join("assets").is_dir() {
        copy_dir(&full.join("assets"), &app.join("assets"))?;
        extra.extend(["--dir".to_string(), format!("{}=assets", s(&app.join("assets")))]);
    }

    // 4. The signed package.
    let key = key_path()?;
    if !key.exists() {
        if let Some(d) = key.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        package::keygen(&["-o".into(), s(&key)])?;
        println!("  Keep a copy of it somewhere safe: updates of your apps must be signed with it.");
    }
    let vpk = build.join(format!("{program}.vpk"));
    let mut a = vec!["--key".to_string(), s(&key), s(&exe)];
    a.extend(extra);
    a.extend(["-o".to_string(), s(&vpk)]);
    package::build(&a)?;
    for t in &to {
        let dest = t.join(format!("{program}.vpk"));
        std::fs::copy(&vpk, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        println!("Copied to {}", shown(&dest));
    }
    println!("Built {}\nIn VEILOS: PKG INSTALL <where you put it>/{program}.vpk", shown(&vpk));
    Ok(())
}

/// `veilpack doctor`: what building needs, and whether it is here.
pub fn doctor(args: &[String]) -> Result<()> {
    if !args.is_empty() {
        return Err("usage: veilpack doctor".into());
    }
    let mut c = true;
    let version = |p: &Path| {
        let out = Command::new(p).arg("--version").output().ok()?;
        String::from_utf8_lossy(&out.stdout).lines().next().map(str::to_string)
    };
    println!("veilpack   ABI {}", crate::abi_text(veil_abi::ABI_VERSION));
    let sdk = sdk();
    match &sdk {
        Ok(p) => println!("SDK        {}", shown(p)),
        Err(e) => println!("SDK        MISSING: {e}"),
    }
    for name in ["clang", "lld-link"] {
        match llvm(name) {
            Ok(p) => println!("{name:<10} {} ({})", version(&p).unwrap_or("doesn't start".into()), shown(&p)),
            Err(e) => {
                c = false;
                println!("{name:<10} MISSING: {e}");
            }
        }
    }
    let cargo = version(Path::new("cargo"));
    match &cargo {
        Some(v) => println!("cargo      {v}"),
        None => println!("cargo      MISSING: Rust apps need it: https://rustup.rs"),
    }
    let rustup = version(Path::new("rustup"));
    if cargo.is_some() && rustup.is_none() {
        println!("rustup     MISSING: Rust apps build with the nightly their rust-toolchain.toml names, which rustup installs: https://rustup.rs");
    }
    match key_path() {
        Ok(k) if k.exists() => println!("your key   {}", shown(&k)),
        Ok(k) => println!("your key   none yet: the first build makes {}", shown(&k)),
        Err(e) => println!("your key   {e}"),
    }
    sdk?;
    let rust = cargo.is_some() && rustup.is_some();
    println!("C and C++ apps: {}. Rust apps: {}.", if c { "ready" } else { "not ready" }, if rust { "ready" } else { "not ready" });
    if c || rust { Ok(()) } else { Err("install LLVM (for C) or Rust, as said above".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_named_after_the_id() {
        assert_eq!(program_of("org.example.notes"), "notes");
        assert_eq!(program_of("org.example.my-game"), "my_game");
        assert_eq!(program_of("org.example.2048"), "app_2048");
    }

    #[test]
    fn hints_name_the_cause() {
        assert!(hint("app.c:1:10: fatal error: 'windows.h' file not found").unwrap().contains("<windows.h>"));
        assert!(hint("lld-link: error: undefined symbol: SDL_Init").unwrap().contains("SDL_Init"));
        assert!(hint("error: cannot find macro `println` in this scope").unwrap().contains("veil::println!"));
        assert!(hint("app.c:3:5: error: expected ';'").is_none());
    }

    #[test]
    fn every_template_is_there() {
        let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/templates");
        for (_, dir, _) in TEMPLATES {
            let toml = AppToml::read(&sdk.join(dir)).unwrap();
            let r = ui::check_app(&sdk.join(dir), &toml).unwrap();
            assert!(r.errors.is_empty() && r.clicks.is_empty() && r.warnings.is_empty(), "{dir}: {:?} {:?} {:?}", r.errors, r.clicks, r.warnings);
        }
    }
}
