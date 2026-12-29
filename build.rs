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
    // When it was committed (Unix time): how sys/update tells newer from older.
    let built = git(&["log", "-1", "--format=%ct"]).unwrap_or_else(|| String::from("0"));
    // Another identity, "commit:time:date", for testing updates.
    let given = std::env::var("VEILOS_BUILD_ID").unwrap_or_default();
    let id: Vec<&str> = given.split(':').collect();
    let (commit, built, date) = match id[..] {
        [c, t, d] => (c.to_string(), t.to_string(), d.to_string()),
        _ => (commit, built, date),
    };
    println!("cargo:rerun-if-env-changed=VEILOS_BUILD_ID");
    // "test" for a test build (.github/workflows/test-build.yml).
    println!("cargo:rerun-if-env-changed=VEILOS_CHANNEL");
    println!("cargo:rustc-env=VEILOS_CHANNEL={}", std::env::var("VEILOS_CHANNEL").unwrap_or_default());
    println!("cargo:rustc-env=VEILOS_BUILT={}", built);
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
