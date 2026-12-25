// No C runtime: our own entry point, nothing linked by default.
/// A .res file with the version resource Windows' own DLLs have: the version
/// ntdll's RtlGetVersion gives. Programs read it to learn which Windows
/// they're on (Chromium stops without one).
fn version_resource(name: &str) -> Vec<u8> {
    const VERSION: [u16; 4] = [10, 0, 19041, 1];
    let align = |v: &mut Vec<u8>| v.resize(v.len().next_multiple_of(4), 0);
    let utf16 = |s: &str| -> Vec<u8> { s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect() };
    // { length, value length, is text, key, padding, value, padding, children }
    let node = |key: &str, text: bool, value: &[u8], children: &[Vec<u8>]| -> Vec<u8> {
        let units = if text { value.len() / 2 } else { value.len() };
        let mut v = [0u16, units as u16, text as u16].iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        v.extend(utf16(key));
        align(&mut v);
        v.extend(value);
        for c in children {
            align(&mut v);
            v.extend(c);
        }
        let n = v.len() as u16;
        v[..2].copy_from_slice(&n.to_le_bytes());
        v
    };
    let text = VERSION.map(|v| v.to_string()).join(".");
    let strings = [
        ("CompanyName", "VEILOS"),
        ("FileDescription", "VEILOS system library"),
        ("FileVersion", &text),
        ("InternalName", name),
        ("OriginalFilename", name),
        ("ProductName", "VEILOS"),
        ("ProductVersion", &text),
    ]
    .map(|(k, v)| node(k, true, &utf16(v), &[]));
    let [major, minor, build, revision] = VERSION.map(u32::from);
    let number = [major << 16 | minor, build << 16 | revision];
    // VS_FIXEDFILEINFO: signature, its version, file and product version,
    // flags mask, flags, VOS_NT_WINDOWS32, VFT_DLL, subtype, date.
    let fixed = [0xFEEF_04BD, 0x1_0000, number[0], number[1], number[0], number[1], 0x3F, 0, 0x4_0004, 2, 0, 0, 0];
    let info = node(
        "VS_VERSION_INFO",
        false,
        &fixed.iter().flat_map(|x: &u32| x.to_le_bytes()).collect::<Vec<u8>>(),
        &[
            node("StringFileInfo", true, &[], &[node("040904B0", true, &[], &strings)]),
            node("VarFileInfo", true, &[], &[node("Translation", false, &[0x09, 0x04, 0xB0, 0x04], &[])]),
        ],
    );
    // The empty entry a .res starts with, then RT_VERSION 16, name 1.
    let entry = |size: usize, kind: u32, id: u32, flags: u32| {
        [size as u32, 0x20, kind << 16 | 0xFFFF, id << 16 | 0xFFFF, 0, flags, 0, 0].iter().flat_map(|x: &u32| x.to_le_bytes()).collect::<Vec<u8>>()
    };
    let mut res = entry(0, 0, 0, 0);
    res.extend(entry(info.len(), 16, 1, 0x30 | 0x409 << 16));
    res.extend(info);
    align(&mut res);
    res
}

fn main() {
    // KernelBase.dll, which build.sh links, gets one too.
    std::fs::create_dir_all("../target/version").unwrap();
    for name in ["kernel32", "KernelBase"] {
        std::fs::write(format!("../target/version/{name}.res"), version_resource(&format!("{name}.dll"))).unwrap();
    }
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-cdylib-link-arg={dir}/../target/version/kernel32.res");
    println!("cargo:rustc-cdylib-link-arg=/NODEFAULTLIB");
    println!("cargo:rustc-cdylib-link-arg=/ENTRY:DllMain");
    // Its own preferred base (win32/build.sh lists them all): the same
    // address in every process, as Windows' system DLLs are.
    println!("cargo:rustc-cdylib-link-arg=/BASE:0x7e0001000000");
    // kernel32 exports these, but they are ntdll's.
    for f in [
        "RtlCaptureContext", "RtlCaptureStackBackTrace", "RtlLookupFunctionEntry", "RtlPcToFileHeader",
        "RtlRaiseException", "RtlRestoreContext", "RtlUnwind", "RtlUnwindEx", "RtlVirtualUnwind",
        "RtlAddFunctionTable", "RtlDeleteFunctionTable",
    ] {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{f}=ntdll.{f}");
    }
}
