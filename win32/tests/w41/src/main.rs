// D3DKMT adapter calls, as a user-mode display driver makes them when it
// starts: list the adapters, ask each what it is and which user-mode
// driver goes with it, pass a private escape (K4's only), close them.
#[link(name = "gdi32")]
extern "system" {
    fn D3DKMTEnumAdapters2(a: *mut EnumAdapters2) -> i32;
    fn D3DKMTOpenAdapterFromLuid(a: *mut OpenFromLuid) -> i32;
    fn D3DKMTCloseAdapter(a: *const u32) -> i32;
    fn D3DKMTQueryAdapterInfo(a: *mut QueryInfo) -> i32;
    fn D3DKMTEscape(a: *mut Escape) -> i32;
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AdapterInfo {
    h: u32,
    luid_low: u32,
    luid_high: i32,
    sources: u32,
    precise: i32,
}

#[repr(C)]
struct EnumAdapters2 {
    num: u32,
    list: *mut AdapterInfo,
}

#[repr(C)]
struct OpenFromLuid {
    luid_low: u32,
    luid_high: i32,
    h: u32,
}

#[repr(C)]
struct QueryInfo {
    h: u32,
    kind: u32,
    data: *mut u8,
    size: u32,
}

#[repr(C)]
struct Escape {
    h: u32,
    device: u32,
    kind: u32,
    flags: u32,
    data: *mut u8,
    size: u32,
    context: u32,
}

fn query(h: u32, kind: u32, buf: &mut [u8]) -> i32 {
    let mut q = QueryInfo { h, kind, data: buf.as_mut_ptr(), size: buf.len() as u32 };
    unsafe { D3DKMTQueryAdapterInfo(&mut q) }
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
fn wide(b: &[u8]) -> String {
    let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
    String::from_utf16_lossy(&u)
}

fn main() {
    // Sizes the kernel copies (d3dkmthk.h, checked against the WDK).
    assert_eq!(std::mem::size_of::<AdapterInfo>(), 0x14);
    assert_eq!(std::mem::size_of::<EnumAdapters2>(), 0x10);
    assert_eq!(std::mem::size_of::<OpenFromLuid>(), 0xC);
    assert_eq!(std::mem::size_of::<QueryInfo>(), 0x18);
    assert_eq!(std::mem::size_of::<Escape>(), 0x20);

    let mut e = EnumAdapters2 { num: 0, list: std::ptr::null_mut() };
    let st = unsafe { D3DKMTEnumAdapters2(&mut e) };
    println!("kmt1: EnumAdapters2 (count) -> {:#x}, {} adapter(s)", st as u32, e.num);
    if st < 0 || e.num == 0 {
        std::process::exit(1);
    }
    let mut list = vec![AdapterInfo::default(); e.num as usize];
    e.list = list.as_mut_ptr();
    let st = unsafe { D3DKMTEnumAdapters2(&mut e) };
    println!("kmt1: EnumAdapters2 -> {:#x}, {} adapter(s)", st as u32, e.num);
    if st < 0 {
        std::process::exit(1);
    }
    let mut bad = 0;
    for (i, a) in list.iter().take(e.num as usize).enumerate() {
        println!("kmt1: adapter {}: LUID {:08x}:{:08x}, {} source(s), handle {}", i, a.luid_high, a.luid_low, a.sources, if a.h != 0 { "ok" } else { "0" });
        let mut b = [0u8; 4];
        let st = query(a.h, 0xF, &mut b);
        let kind = u32_at(&b, 0);
        println!("kmt1:   ADAPTERTYPE -> {:#x}: render {} display {} software {}", st as u32, kind & 1, kind >> 1 & 1, kind >> 2 & 1);
        let st = query(a.h, 0xD, &mut b);
        println!("kmt1:   DRIVERVERSION -> {:#x}: WDDM {}", st as u32, u32_at(&b, 0));
        if kind & 4 != 0 {
            // Microsoft's software adapter: no user-mode driver to ask about.
            continue;
        }
        let mut name = [0u8; 0x20C];
        name[0..4].copy_from_slice(&2u32.to_le_bytes()); // KMTUMDVERSION_DX11
        let st = query(a.h, 1, &mut name);
        let umd = wide(&name[4..]);
        let file = umd.rsplit(['\\', '/']).next().unwrap_or("").to_string();
        println!("kmt1:   UMDRIVERNAME (D3D11) -> {:#x}: {}", st as u32, file);
        if st < 0 {
            bad += 1;
        }
        let mut addr = [0u8; 0xC];
        let st = query(a.h, 6, &mut addr);
        println!("kmt1:   ADAPTERADDRESS -> {:#x}: {:02x}:{:02x}.{}", st as u32, u32_at(&addr, 0), u32_at(&addr, 4), u32_at(&addr, 8));
        let mut seg = [0u8; 0x18];
        let st = query(a.h, 3, &mut seg);
        println!("kmt1:   GETSEGMENTSIZE -> {:#x}: video {} MiB, shared {} MiB", st as u32, u64_at(&seg, 0) >> 20, u64_at(&seg, 0x10) >> 20);
        let k4 = file.starts_with("k4umd");
        if k4 {
            let mut p = vec![0u8; 64];
            let st = query(a.h, 0, &mut p);
            println!("kmt1:   UMDRIVERPRIVATE -> {:#x}: {:08x} {}", st as u32, u32_at(&p, 0), u32_at(&p, 4));
            if st < 0 || u32_at(&p, 0) != u32::from_be_bytes(*b"K4UM") || u32_at(&p, 4) != 64 {
                bad += 1;
            }
        } else if file.starts_with("nvld") {
            // NVIDIA's: what its driver gives its user-mode half, reported
            // only (its size is the driver's own business).
            for size in [0x100usize, 0x1000, 0x10000] {
                let mut p = vec![0u8; size];
                let st = query(a.h, 0, &mut p);
                let head: Vec<String> = p[..32].chunks(4).map(|c| format!("{:08x}", u32::from_le_bytes(c.try_into().unwrap()))).collect();
                let used = p.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
                println!("kmt1:   UMDRIVERPRIVATE ({:#x} bytes) -> {:#x}: {} bytes used, {}", size, st as u32, used, head.join(" "));
            }
        }
        if k4 {
            let mut d = [0x11223344u32, 0];
            let mut x = Escape { h: a.h, device: 0, kind: 0, flags: 0, data: d.as_mut_ptr() as *mut u8, size: 8, context: 0 };
            let st = unsafe { D3DKMTEscape(&mut x) };
            println!("kmt1:   Escape -> {:#x}: {:08x}", st as u32, d[1]);
            if st < 0 || d[1] != 0x44332211 {
                bad += 1;
            }
        }
        let mut o = OpenFromLuid { luid_low: a.luid_low, luid_high: a.luid_high, h: 0 };
        let st = unsafe { D3DKMTOpenAdapterFromLuid(&mut o) };
        let st2 = unsafe { D3DKMTCloseAdapter(&o.h) };
        println!("kmt1:   OpenAdapterFromLuid -> {:#x}, close -> {:#x}", st as u32, st2 as u32);
        if st < 0 || st2 < 0 {
            bad += 1;
        }
    }
    for a in list.iter().take(e.num as usize) {
        if unsafe { D3DKMTCloseAdapter(&a.h) } < 0 {
            bad += 1;
        }
    }
    let st = unsafe { D3DKMTCloseAdapter(&list[0].h) };
    println!("kmt1: closing a closed handle -> {}", if st < 0 { "fails" } else { "succeeds (wrong)" });
    if st >= 0 {
        bad += 1;
    }
    println!("kmt1: {}", if bad == 0 { "pass" } else { "FAIL" });
    std::process::exit(if bad == 0 { 0 } else { 1 });
}
