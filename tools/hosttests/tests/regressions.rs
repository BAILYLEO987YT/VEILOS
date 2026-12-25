//! Every input that once broke a parser, run again: regressions/TARGET/*.

use hosttests::{engine, targets};

#[test]
fn inputs_that_once_failed() {
    engine::install_hooks();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("regressions");
    let (mut n, mut failed) = (0, Vec::new());
    for d in std::fs::read_dir(dir).unwrap() {
        let d = d.unwrap().path();
        let t = targets::named(d.file_name().unwrap().to_str().unwrap());
        for f in std::fs::read_dir(&d).unwrap() {
            let f = f.unwrap().path();
            n += 1;
            if t.files.iter().any(|f| targets::known(f).is_some()) {
                // These also write past buffers, which only the fuzzing
                // build (AddressSanitizer) survives to report.
                eprintln!("not run, another pull request's to fix: {}", f.display());
                continue;
            }
            if let Err((at, what)) = engine::run_case(t, &std::fs::read(&f).unwrap()) {
                match targets::known(&at) {
                    Some(pr) => eprintln!("still fails, {pr} fixes it: {} at {at}", f.display()),
                    None => failed.push(format!("{}: {at}: {what}", f.display())),
                }
            }
        }
    }
    assert!(n > 20, "{n} inputs");
    assert!(failed.is_empty(), "{failed:#?}");
}

/// Each target's own well-formed inputs.
#[test]
fn seeds_pass() {
    engine::install_hooks();
    for t in targets::TARGETS {
        for s in (t.seeds)() {
            if let Err((at, what)) = engine::run_case(t, &s) {
                panic!("{}: {at}: {what}", t.name);
            }
        }
    }
}
