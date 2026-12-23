//! `hosttests [--secs N] [--jobs N] [--seed N] [--dir DIR] [NAME...]`: fuzz
//! every parser (or those named) for N seconds each. `--replay` runs the kept
//! inputs once instead, for coverage. `--files` lists the files each target
//! tests. Exits with 1 if anything was found. run.sh calls this.

use hosttests::{engine, targets};

fn main() {
    let mut o = engine::Options { secs: 20, seed: 1, dir: "target/fuzz".into() };
    let mut jobs = std::thread::available_parallelism().map_or(1, |n| n.get());
    let (mut names, mut child, mut replay) = (Vec::new(), None, false);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = || args.next().unwrap_or_else(|| panic!("{a} needs a value"));
        match a.as_str() {
            "--secs" => o.secs = value().parse().unwrap(),
            "--seed" => o.seed = value().parse().unwrap(),
            "--jobs" => jobs = value().parse().unwrap(),
            "--dir" => o.dir = value().into(),
            "--child" => child = Some(value()),
            "--replay" => replay = true,
            "--files" => {
                for t in targets::TARGETS {
                    println!("{} {}", t.name, t.files.join(" "));
                }
                return;
            }
            _ => names.push(a),
        }
    }
    if let Some(name) = child {
        return engine::child(targets::named(&name), &o);
    }
    let list: Vec<_> = targets::TARGETS.iter().filter(|t| names.is_empty() || names.iter().any(|n| n == t.name)).collect();
    assert!(!list.is_empty(), "no such target");
    if replay {
        engine::install_hooks();
        for t in list {
            let kept = std::fs::read_dir(o.dir.join("corpus").join(t.name)).into_iter().flatten().flatten().filter_map(|e| std::fs::read(e.path()).ok());
            for input in (t.seeds)().into_iter().chain(kept) {
                if let Err((at, what)) = engine::run_case(t, &input) {
                    println!("{}: {at}: {what}", t.name);
                }
            }
        }
        return;
    }
    std::fs::create_dir_all(&o.dir).unwrap();
    let n = engine::parent(&list, &o, jobs);
    if n > 0 {
        println!("{n} finding(s); the inputs are under {}", o.dir.join("found").display());
        std::process::exit(1);
    }
}
