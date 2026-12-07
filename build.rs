// The build VEILOS says it is (Settings' About): the commit it was built
// from and its date, as tools/package_release.sh writes in VERSION.txt.
// "unknown" outside a git checkout.

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn main() {
    let commit = git(&["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| String::from("unknown"));
    let date = git(&["log", "-1", "--format=%cd", "--date=short"]).unwrap_or_else(|| String::from("unknown"));
    println!("cargo:rustc-env=VEILOS_COMMIT={}", commit);
    println!("cargo:rustc-env=VEILOS_DATE={}", date);
    // Again when HEAD moves (a commit, a checkout).
    if let Some(dir) = git(&["rev-parse", "--git-dir"]) {
        println!("cargo:rerun-if-changed={}/HEAD", dir);
        if let Some(r) = git(&["symbolic-ref", "-q", "HEAD"]) {
            println!("cargo:rerun-if-changed={}/{}", dir, r);
        }
        println!("cargo:rerun-if-changed={}/packed-refs", dir);
    }
    println!("cargo:rerun-if-changed=build.rs");
}
