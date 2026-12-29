//! The kernel's src/fs, by path. FSCRASH_FS names another copy of it, to run
//! the same test on another version (git show REV:src/fs/fat.rs ...).
use std::{env, fs, path::Path};

fn main() {
    println!("cargo:rerun-if-env-changed=FSCRASH_FS");
    println!("cargo:rustc-check-cfg=cfg(has_journal)");
    let here = env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = env::var("FSCRASH_FS").unwrap_or(format!("{here}/../../src/fs"));
    let dir = fs::canonicalize(&dir).expect("the kernel's src/fs");
    let mut out = String::new();
    for m in ["block", "fat", "fat_check", "file_cache", "journal", "vfs"] {
        let f = dir.join(format!("{m}.rs"));
        println!("cargo:rerun-if-changed={}", f.display());
        if f.exists() {
            out += &format!("#[path = {:?}] pub mod {m};\n", f.display().to_string());
            if m == "journal" {
                println!("cargo:rustc-cfg=has_journal");
            }
        }
    }
    fs::write(Path::new(&env::var("OUT_DIR").unwrap()).join("fs.rs"), out).unwrap();
}
