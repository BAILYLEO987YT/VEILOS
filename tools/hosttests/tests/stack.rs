//! How much stack the recursive parsers take. The kernel's stacks are
//! small (64 KiB for a kernel thread, 256 KiB for a program's system calls,
//! 1 MiB for the main loop), and running past one is not a panic but
//! whatever lies below it overwritten.

use hosttests::{engine, images, nt::registry, targets};

const THREAD: usize = 64 << 10;
const SYSCALL: usize = 256 << 10;
const MAIN: usize = engine::KERNEL_STACK;

/// The stack `f` uses, in bytes.
fn stack_of(f: impl FnOnce() + Send) -> usize {
    const ROOM: usize = 64 << 20;
    const MARK: u64 = 0x5AFE_57AC_5AFE_57AC;
    /// What may be used and not seen: `measure`'s own frame is up here too.
    const MARGIN: usize = 4096;
    #[inline(never)]
    fn call(f: impl FnOnce()) {
        f();
        std::hint::black_box(());
    }
    #[inline(never)]
    fn measure(f: impl FnOnce()) -> usize {
        let here = 0u8;
        let top = (&raw const here as usize & !7) - MARGIN;
        let bottom = top - ROOM;
        for a in (bottom..top).step_by(8) {
            unsafe { (a as *mut u64).write_volatile(MARK) };
        }
        call(f);
        let used = (bottom..top).step_by(8).find(|&a| unsafe { (a as *const u64).read_volatile() } != MARK);
        MARGIN + used.map_or(0, |a| top - a)
    }
    std::thread::scope(|s| std::thread::Builder::new().stack_size(ROOM + (1 << 20)).spawn_scoped(s, || measure(f)).unwrap().join().unwrap())
}

/// The registry's file and the VFS are one for the process.
static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn registry_as_deep_as_it_goes() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    images::files(&[]);
    registry::restart();
    // A program's RegCreateKeyEx with a path as long as a name may be.
    let mut deep = 0;
    for levels in [100, 500, 8000] {
        let name: Vec<u16> = "a\\".repeat(levels).encode_utf16().collect();
        let mut c = nt_abi::reg::RegCall { op: nt_abi::reg::CREATE, key: 0x8000_0002, name: name.as_ptr() as u64, name_len: name.len() as u32, ..Default::default() };
        if registry::call(1, &raw mut c as u64, &|_, _| true) == 0 {
            deep = levels;
        }
    }
    let save = stack_of(|| registry::tick(10_000));
    let load = stack_of(|| {
        registry::restart();
        registry::kernel_key("HKLM", false);
    });
    println!("{deep} levels: saving takes {save} bytes of stack, loading {load}");
    // FLUSH saves, and the first use loads, in a program's system call.
    assert!(save.max(load) < SYSCALL / 2);
    // And what was saved is read back, not set aside as damaged.
    assert_eq!(registry::kernel_key(&format!("HKLM{}", "\\a".repeat(deep)), false), Some(false));
    assert!(images::file("/etc/registry.bad").is_none());
    registry::process_exited(1);
}

fn vsh_stack(text: &str) -> usize {
    stack_of(|| (targets::named("vsh").run)(text.as_bytes()))
}

#[test]
fn vsh_nesting() {
    // (what, how it opens, its middle, how it closes)
    let shapes = [
        ("blocks", "if 1 {", "", "}"),
        ("else if", "if 0 {} else ", "if 1 {}", ""),
        ("loops", "for i in (1) {", "", "}"),
        ("a sum", "1+", "1", ""),
        ("a chain of ands", "1 and ", "1", ""),
        ("indexes", "", "x", "[0]"),
        ("fields", "", "x", ".a"),
        ("brackets", "(", "1", ")"),
        ("minuses", "-", "1", ""),
        ("handlers", "x = {on_a: {", "", "}};"),
        ("spreads", "x = {...", "{}", "};"),
    ];
    for (what, open, middle, close) in shapes {
        let mut worst = 0;
        for n in [10, 100, 10_000] {
            worst = worst.max(vsh_stack(&format!("var x = 1; {}{middle}{}", open.repeat(n), close.repeat(n))));
        }
        println!("{what}: {worst} bytes");
        assert!(worst < MAIN / 2, "{what} takes {worst} bytes of stack");
    }
    // Calls as deep as they go, each deep in blocks and expressions.
    let deep = format!("function f(a) {{ {} return {}f(a){}; {} }} f(1);", "if 1 {".repeat(10), "(1+".repeat(10), ")".repeat(10), "}".repeat(10));
    let used = vsh_stack(&deep);
    println!("calls: {used} bytes");
    assert!(used < MAIN / 2);
}

#[test]
fn thumbnails_and_disks() {
    for (name, room) in [("gif", THREAD), ("ntfs", THREAD), ("exfat", THREAD), ("disk", THREAD), ("pe", SYSCALL), ("image", SYSCALL), ("font", MAIN), ("inf", SYSCALL), ("pci", MAIN)] {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let t = targets::named(name);
        let used = (t.seeds)().iter().map(|s| stack_of(|| (t.run)(s))).max().unwrap();
        println!("{name}: {used} bytes");
        assert!(used < room / 2, "{name} takes {used} bytes of stack");
    }
}
