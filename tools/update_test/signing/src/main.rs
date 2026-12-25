//! signing-test ROOT_PUBLIC_HEX MANIFEST SIGNATURE [NOW] -- exit 0 if VEILOS
//! would take it; else 1, and why.
extern crate alloc;

#[path = "../../../../src/sys/update/manifest.rs"]
#[allow(dead_code)]
mod manifest;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let root = manifest::unhex(&a[0]).expect("the root key");
    let now = a.get(3).map(|n| n.parse().unwrap()).unwrap_or_else(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs());
    let text = std::fs::read(&a[1]).unwrap();
    let r = manifest::check_signature(&root, &text, &std::fs::read(&a[2]).unwrap(), Some(now)).and_then(|_| manifest::Manifest::parse(&text));
    match r {
        Ok(m) => println!("taken: {}", m.commit),
        Err(e) => {
            println!("refused: {}", e);
            std::process::exit(1);
        }
    }
}
