//! What is fuzzed: for each parser, how an input reaches it, and what must
//! hold of the answer.

use std::collections::BTreeMap;

use crate::engine::{KERNEL_HEAP, Target};
use crate::fs::vfs::{BlockDevice, FileSystem, FileType};
use crate::images::{self, Sparse};

pub static TARGETS: &[Target] = &[
    Target { name: "gif", files: &["src/gfx/gif_decoder.rs"], run: gif, seeds: gif_seeds, words: &[], max_len: 1 << 16, fixed: false },
    Target { name: "vecicon", files: &["src/gfx/vecicon.rs"], run: vecicon, seeds: vecicon_seeds, words: &[], max_len: 1 << 11, fixed: false },
    Target { name: "font", files: &["src/gfx/font.rs"], run: font, seeds: || vec![images::font()], words: &[], max_len: 1 << 14, fixed: true },
    Target { name: "png", files: &["src/gfx/png_write.rs"], run: png, seeds: || vec![vec![7; 300], (0..=255).collect()], words: &[], max_len: 1 << 14, fixed: false },
    Target { name: "icon", files: &["src/gfx/icon.rs"], run: icon, seeds: || vec![images::ico(), images::icon_program()], words: &[], max_len: 1 << 14, fixed: true },
    Target { name: "lnk", files: &["src/gui/lnk.rs"], run: lnk, seeds: || vec![images::lnk(), crate::gui::lnk::parse(&images::lnk()).unwrap().to_bytes(true)], words: &[], max_len: 1 << 12, fixed: false },
    Target { name: "cmd", files: &["win32/cmd/src/lang.rs"], run: cmd, seeds: || CMD_SEEDS.iter().map(|s| s.as_bytes().to_vec()).collect(), words: &["if ", "for /f ", " in (", ") do ", " else ", "&&", "||", "2>&1", "%~dp1", "%a:~1,2%", "/i ", "^", "<<="], max_len: 1 << 11, fixed: false },
    Target { name: "props", files: &["win32/shell32/src/props.rs"], run: props, seeds: || vec![crate::props::to_block(&props_seed())], words: &["1SPS"], max_len: 1 << 11, fixed: false },
    Target { name: "pe", files: &["src/exec/executable.rs"], run: pe, seeds: || vec![images::pe(), images::elf()], words: &[], max_len: 1 << 14, fixed: true },
    Target { name: "image", files: &["src/exec/image.rs"], run: image, seeds: || vec![images::pe()], words: &[], max_len: 1 << 14, fixed: true },
    Target { name: "sxs", files: &["src/exec/sxs.rs"], run: sxs, seeds: || vec![SXS_PROGRAM.into(), SXS_ASSEMBLY.into()], words: &["<file name='", "<dependentAssembly>", "<assemblyIdentity name=\"", "<!--", "/>"], max_len: 1 << 13, fixed: false },
    Target { name: "ntfs", files: &["src/fs/ntfs.rs"], run: ntfs, seeds: || vec![images::ntfs().to_input()], words: &[], max_len: 1 << 16, fixed: true },
    Target { name: "exfat", files: &["src/fs/exfat.rs"], run: exfat, seeds: || vec![images::exfat().to_input()], words: &[], max_len: 1 << 16, fixed: true },
    Target { name: "fat", files: &["src/fs/fat.rs", "src/fs/fat_check.rs", "src/fs/journal.rs"], run: fat, seeds: fat_seeds, words: &[], max_len: 1 << 16, fixed: true },
    Target { name: "disk", files: &["src/fs/block.rs"], run: disk, seeds: disk_seeds, words: &[], max_len: 1 << 16, fixed: true },
    Target { name: "inf", files: &["src/nt/ntos/inf.rs"], run: inf, seeds: inf_seeds, words: INF_WORDS, max_len: 1 << 13, fixed: false },
    Target { name: "regfile", files: &["src/nt/registry.rs"], run: regfile, seeds: regfile_seeds, words: &[], max_len: 1 << 16, fixed: false },
    Target { name: "regcalls", files: &["src/nt/registry.rs"], run: regcalls, seeds: regcalls_seeds, words: &["\\", "HKLM", "a\\a\\a\\a\\"], max_len: 1 << 13, fixed: false },
    Target { name: "vsh", files: &["src/vsh/vsh_lang.rs"], run: vsh, seeds: vsh_seeds, words: VSH_WORDS, max_len: 1 << 16, fixed: false },
    Target { name: "compress", files: &["src/sys/compression.rs"], run: compress, seeds: compress_seeds, words: &["false", "\u{0}", "MZ"], max_len: 1 << 14, fixed: false },
    Target { name: "text", files: &["src/userland/text_encoding.rs", "src/userland/text_buffer.rs"], run: text, seeds: text_seeds, words: &["\r\n", "\n", "\u{FEFF}", "é"], max_len: 1 << 13, fixed: false },
    Target { name: "timezone", files: &["src/sys/timezone.rs", "win32/nt_abi/src/tz.rs"], run: timezone, seeds: timezone_seeds, words: &["VTZ1\n", "zone=", "UTC", "rtc=local", "auto=off", "set=yes"], max_len: 1 << 10, fixed: false },
    Target { name: "ntp", files: &["src/net/ntp.rs"], run: ntp, seeds: ntp_seeds, words: &[], max_len: 1 << 7, fixed: false },
    Target { name: "kept", files: &["src/security/kept.rs"], run: kept, seeds: || vec![sys_kept_seed()], words: &["@crc=", "\n"], max_len: 1 << 11, fixed: false },
    Target { name: "browser", files: &["src/sys/browser/pgp.rs", "src/sys/browser/release.rs"], run: browser, seeds: browser_seeds, words: &["-----BEGIN PGP SIGNATURE-----\n\n", "=", "tag/v", "VEILOS browser 1\n"], max_len: 1 << 11, fixed: false },
    Target { name: "wifi_frames", files: &["src/drivers/net/bss.rs", "src/drivers/net/pmf.rs", "src/drivers/net/sae.rs"], run: wifi_frames, seeds: wifi_frames_seeds, words: &[], max_len: 1 << 10, fixed: false },
    Target { name: "wpa", files: &["src/drivers/net/wpa.rs"], run: wpa, seeds: wpa_seeds, words: &[], max_len: 1 << 11, fixed: false },
    Target { name: "wifimodes", files: &["src/drivers/net/ht.rs", "src/drivers/net/ampdu.rs"], run: wifi_modes, seeds: wifi_modes_seeds, words: &[], max_len: 1 << 10, fixed: false },
    Target { name: "hidreport", files: &["src/drivers/usb/hid_report.rs"], run: hid_report, seeds: || MOUSE_REPORTS.iter().map(|d| [&[d.len() as u8], *d, &[1, 2, 3, 4, 5, 6]].concat()).collect(), words: &[], max_len: 1 << 9, fixed: false },
    Target { name: "touchpad", files: &["src/drivers/touchpad/device.rs", "src/drivers/touchpad/gestures.rs"], run: touchpad, seeds: touchpad_seeds, words: &[], max_len: 1 << 10, fixed: false },
    Target { name: "sbc", files: &["src/drivers/usb/sbc.rs"], run: sbc, seeds: || vec![[&[2, 1, 0, 53][..], &[0x55; 512]].concat(), vec![0, 0, 1, 250]], words: &[], max_len: 1 << 11, fixed: false },
    Target { name: "meshmap", files: &["src/net/mesh_map.rs"], run: meshmap, seeds: || vec![crate::mesh_map::encode(Some([1; 8]), &[([2; 8], crate::mesh_map::Kind::Cable), ([3; 8], crate::mesh_map::Kind::Through)])], words: &[], max_len: 1 << 11, fixed: false },
    Target { name: "pci", files: &["src/hal/pci.rs"], run: pci, seeds: pci_seeds, words: &[], max_len: 1 << 13, fixed: true },
    Target { name: "cab", files: &["win32/msi/src/cab.rs", "win32/msi/src/huffman.rs", "win32/msi/src/lzx.rs", "win32/msi/src/mszip.rs"], run: crate::msi::cabinet, seeds: || vec![crate::msi::lzx_cabinet().0], words: &["MSCF", "CK"], max_len: 1 << 13, fixed: true },
    Target { name: "msi", files: &["win32/msi/src/cfb.rs", "win32/msi/src/table.rs"], run: crate::msi::package, seeds: || vec![crate::msi::SMALL.to_vec()], words: &[], max_len: 1 << 15, fixed: true },
    Target { name: "rtf", files: &["win32/riched20/src/rtf.rs"], run: rtf, seeds: || vec![RTF.to_vec()], words: &["{\\rtf1", "\\uc", "\\u-", "\\'", "\\bin", "\\*", "}"], max_len: 1 << 13, fixed: false },
    Target { name: "condition", files: &["win32/msi/src/expr.rs"], run: crate::msi::condition, seeds: || vec![b"NOT (A>=1 OR [N]=\"b\") AND &F=3".to_vec(), b"{[[N]] [#f] [$C] [%P]}[\\[]x[~]".to_vec()], words: &["AND ", "(", "[", "{", "><", "\""], max_len: 1 << 12, fixed: false },
];

/// Kernel files another open pull request is changing, and which: what is
/// found in them is reported as known, not as a failure.
pub const ELSEWHERE: &[(&str, &str)] = &[];

pub fn known(at: &str) -> Option<&'static str> {
    ELSEWHERE.iter().find(|(f, _)| at.contains(f)).map(|(_, pr)| *pr)
}

pub fn named(name: &str) -> &'static Target {
    TARGETS.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("no target {name}"))
}

/// Takes an input apart.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn u8(&mut self) -> u8 {
        self.take(1).first().copied().unwrap_or(0)
    }
    fn u16(&mut self) -> u16 {
        u16::from_le_bytes([self.u8(), self.u8()])
    }
    fn take(&mut self, n: usize) -> &'a [u8] {
        let (a, b) = self.0.split_at(n.min(self.0.len()));
        self.0 = b;
        a
    }
}

// -----| pictures |-----

fn vecicon_seeds() -> Vec<Vec<u8>> {
    vec![b"M4 12h16M12 4v16".to_vec(), b"M3 12a9 9 0 1 0 18 0a9 9 0 1 0-18 0zM8.5,4 Q12 2 15 4 c1 2 3 -4 -.5 8 L2 2V9 z".to_vec()]
}

/// A script's icon: read, then drawn both ways.
pub fn vecicon(d: &[u8]) {
    use crate::gfx::vecicon::*;
    let Ok(text) = std::str::from_utf8(d) else { return };
    let Ok(icon) = Icon::parse(text) else { return };
    for (px, stroke) in [(18, 460), (7, 0)] {
        assert_eq!(icon.mask(px, stroke).len(), (px * px) as usize);
    }
}

fn gif_seeds() -> Vec<Vec<u8>> {
    vec![images::gif()]
}

pub fn gif(d: &[u8]) {
    use crate::gfx::gif_decoder::{decode_gif, decode_gif_first};
    let first = decode_gif_first(d, KERNEL_HEAP / 16);
    if let Some(g) = &first {
        assert_eq!(g.frames.len(), 1);
    }
    drop(first);
    if let Some(g) = decode_gif(d, KERNEL_HEAP / 16) {
        assert!(!g.frames.is_empty());
        for f in &g.frames {
            assert_eq!(f.pixels.len(), f.width as usize * f.height as usize * 4);
        }
    }
}

/// Stands for the PNG decoder the host gives the engine: width, height,
/// then the colour every pixel has.
fn fake_png(d: &[u8]) -> Option<(u32, u32, Vec<u32>)> {
    let (w, h) = (*d.first()? as u32, *d.get(1)? as u32);
    Some((w, h, vec![u32::from_be_bytes([*d.get(3)?, 1, 2, *d.get(2)?]); (w * h) as usize]))
}

pub fn font(d: &[u8]) {
    use crate::gfx::font::*;
    set_png_decoder(fake_png);
    let Ok(f) = Font::parse(d.to_vec()) else { return };
    let n = f.num_glyphs();
    for gid in (0..n.min(6)).chain([n - 1, n, u16::MAX]) {
        for size in [64, 13 * 64, 256 * 64, 0] {
            if let Some(g) = render_glyph(&f, gid, size, 64) {
                assert_eq!(g.data.len(), (g.w * g.h) as usize);
            }
        }
        f.advance(gid);
    }
    for (a, b) in [(1, 2), (2, 1), (0, 0), (n - 1, 3)] {
        f.kern(a, b);
    }
    let text = "AB 1A\tB\u{1F600}\u{FE0F}é12\n";
    for style in [TextStyle::px(14), TextStyle::px(200).tabular().spacing(20), TextStyle::px(13).cells(8 * 64)] {
        let w = measure(&f, text, &style);
        fit_with_ellipsis(&f, text, &style, w / 2);
        f.metrics(style.size_q6);
        f.baseline_for_centre(100, style.size_q6);
    }
    let mut lib = FontLibrary::new();
    lib.add(f);
    lib.pick("Test", 700, true).unwrap();
}

pub fn png(d: &[u8]) {
    let w = d.first().map_or(0, |&b| b as usize % 40);
    let px: Vec<u32> = d.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
    let h = if w == 0 { 0 } else { px.len() / w };
    let out = crate::gfx::png_write::encode_rgb(&px, w, h);
    assert_eq!(out[16..24], [(w as u32).to_be_bytes(), (h as u32).to_be_bytes()].concat());
}

// -----| programs |-----

pub fn pe(d: &[u8]) {
    use crate::exec::executable::{ElfFile, PeFile};
    if let Ok(p) = PeFile::parse(d) {
        p.print_info();
        for rva in [0, 0x1000, p.entry_point as u32, u32::MAX] {
            if let Some(at) = PeFile::rva_to_offset(&p.sections, rva) {
                // It may be past the file's end, which callers check.
                let _ = d.get(at..);
            }
        }
    }
    if let Ok(e) = ElfFile::parse(d) {
        e.print_info();
    }
}

/// What brave.exe's manifest says of its DLLs, and the manifest it means.
pub const SXS_PROGRAM: &str = r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
<dependency><dependentAssembly><assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0"/></dependentAssembly></dependency>
<!-- <assemblyIdentity name="not.this" version="1"/> --><dependency><dependentAssembly><assemblyIdentity type="win32" name="159.1.101.68" version="159.1.101.68" language="*"/></dependentAssembly></dependency></assembly>"#;
pub const SXS_ASSEMBLY: &str = "<assembly
  xmlns='urn:schemas-microsoft-com:asm.v1' manifestVersion='1.0'>
  <assemblyIdentity
      name='159.1.101.68'
      version='159.1.101.68'
      type='win32'/>
  <file name='chrome_elf.dll'/>
</assembly>";

/// Any bytes as a program's manifest and as its assembly's, and as the
/// resources of an image.
pub fn sxs(d: &[u8]) {
    use crate::exec::sxs::*;
    let m = parse(d);
    let whole = |dll: &(String, String)| {
        let name = dll.1.strip_prefix("/app/").expect("outside the program's folder");
        assert!(name.split('/').count() <= 2 && !name.split('/').any(|p| p == ".." || p.contains('\\')), "{name}");
    };
    private_dlls("/app", &m, &|_| Some(d.to_vec())).iter().for_each(whole);
    private_dlls("/app", &parse(SXS_PROGRAM.as_bytes()), &|_| Some(d.to_vec())).iter().for_each(whole);
    embedded(0, &|rva, len| d.get(rva as usize..(rva as usize).checked_add(len)?).map(<[u8]>::to_vec));
}

pub struct Bin<'a>(pub &'a [u8]);

impl crate::exec::image::ImageFile for Bin<'_> {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> Option<usize> {
        let rest = self.0.get(usize::try_from(off).ok()?..).unwrap_or_default();
        let n = rest.len().min(buf.len());
        buf[..n].copy_from_slice(&rest[..n]);
        Some(n)
    }
}

pub fn icon(d: &[u8]) {
    use crate::gfx::icon::{description, from_ico, from_program, Icon};
    if let Some(d) = description(&Bin(d)) {
        assert!(!d.is_empty() && d.chars().count() <= 60);
    }
    for want in [16, 48] {
        for i in [from_ico(d, want), from_program(&Bin(d), 0, want), from_program(&Bin(d), -7, want)] {
            if let Some(Icon::Pixels(w, h, px)) = i {
                assert_eq!(px.len(), (w * h * 4) as usize);
            }
        }
    }
}

/// What's written from what was read reads the same.
/// A shortcut's properties, as VS Code's installer sets them, and more.
pub fn props_seed() -> Vec<crate::props::Prop> {
    use crate::props::{Prop, Value};
    let set = [0x55, 0x28, 0x4C, 0x9F, 0x79, 0x9F, 0x39, 0x4B, 0xA8, 0xD0, 0xE1, 0xD4, 0x2D, 0xE1, 0xD5, 0xF3];
    vec![
        Prop { set, id: 5, value: Value::Text("Microsoft.VisualStudioCode".encode_utf16().collect()) },
        Prop { set: [7; 16], id: 2, value: Value::Plain(19, [1, 2, 3, 4, 0, 0, 0, 0]) },
        Prop { set, id: 9, value: Value::Plain(11, [0xFF, 0xFF, 0, 0, 0, 0, 0, 0]) },
        Prop { set, id: 26, value: Value::Guid([9; 16]) },
    ]
}

const CMD_SEEDS: [&str; 5] = [
    "if /i not \"%1\"==\"a b\" (echo x>out.txt 2>&1) else (\ngoto :end\n)",
    "for /f \"tokens=1,2* delims=,\" %a in ('dir /b') do @echo %~nxa & set b=%b:~0,-2%",
    "@echo off & a || b && (c | d) >> \"x y\" ^& %PATH:;= % %%x %~dpnx0 %*",
    "for /l %i in (1,1,10) do if exist %i del %i",
    "a=(1+2)*3<<2, b|=~a^5&0x1f, !c%010, -d",
];

/// A command line, a file name's pattern or a sum: whatever it is, it's read.
pub fn cmd(d: &[u8]) {
    use crate::cmd_lang::*;
    struct Some3(bool);
    impl Names for Some3 {
        fn get(&self, n: &str) -> Option<String> {
            (n.len() < 3).then(|| "a \"é^& b".into())
        }
        fn argument(&self, n: usize) -> Option<String> {
            self.0.then(|| n.to_string())
        }
        fn all(&self) -> String {
            "1 2".into()
        }
        fn modified(&self, how: &str, value: &str) -> String {
            format!("{how}{value}")
        }
        fn batch(&self) -> bool {
            self.0
        }
    }
    let s = String::from_utf8_lossy(d);
    for batch in [false, true] {
        let line = expand(&s, &Some3(batch));
        if let Ok(n) = parse(&line) {
            let same = put(&n, &[], &|_, v| v.into());
            assert_eq!(n, same);
            put(&n, &[('a', "é".into()), ('b', String::new())], &|h, v| format!("{h}{v}"));
        }
    }
    words(&s);
    split_command(&s);
    sum(&s, &|n| n.len() as i32, &mut |_, _| ());
    number(&s);
    if let Some((a, b)) = s.split_once('\n') {
        fits(a, b);
    }
    assert!(fits(&s, "*"));
}

/// What's read is written and read back the same.
pub fn props(d: &[u8]) {
    use crate::props::{from_blocks, to_block};
    let p = from_blocks(d);
    let q = from_blocks(&to_block(&p));
    assert!(p.len() == q.len() && p.iter().all(|x| q.contains(x)), "{p:?} {q:?}");
}

pub fn lnk(d: &[u8]) {
    use crate::gui::lnk::parse;
    let Some(l) = parse(d) else { return };
    let again = parse(&l.to_bytes(false)).expect("one of its own");
    // (A NUL ends a path, and 0 is written as the usual way to show.)
    if !l.target.contains('\0') && l.show != 0 {
        assert_eq!(again, l);
    }
}

/// As modules.rs loads a DLL: its headers, its pages brought in from the
/// file and relocated, then its tables read where it is mapped.
pub fn image(d: &[u8]) {
    use crate::exec::executable::PeFile;
    use crate::exec::image::*;
    let Ok(pe) = PeFile::parse(d) else { return };
    let opt = u32::from_le_bytes(d[0x3C..0x40].try_into().unwrap()) as usize + 24;
    let Some(size) = d.get(opt + 56..opt + 60).map(|b| u32::from_le_bytes(b.try_into().unwrap())) else { return };
    let Some(headers) = d.get(opt + 60..opt + 64).map(|b| u32::from_le_bytes(b.try_into().unwrap())) else { return };
    let sections: Vec<Sec> = pe.sections.iter().map(|s| Sec {
        va: s.virtual_address,
        vsize: s.virtual_size,
        raw_ptr: s.pointer_to_raw_data,
        raw_size: s.size_of_raw_data,
        chars: s.characteristics,
    }).collect();
    let file = Bin(d);
    let relocs = index_relocs(&file, &sections, pe.reloc_dir);
    // The pages at the end of what 32 bits reach.
    for rva in [0xFFFF_F000u32, 0xFFFF_E000, 0x8000_0000] {
        if rva < size {
            fill_page(&file, headers, &sections, 0x1_0000, &relocs, rva, &mut [0; 4096]);
        }
    }
    if size == 0 || size > 0x10_0000 {
        return;
    }
    let mut mem = vec![0u8; size as usize];
    let base = mem.as_mut_ptr() as u64;
    let delta = base.wrapping_sub(pe.image_base);
    for (i, page) in mem.chunks_mut(4096).enumerate() {
        let mut b = [0u8; 4096];
        fill_page(&file, headers, &sections, delta, &relocs, i as u32 * 4096, &mut b);
        page.copy_from_slice(&b[..page.len()]);
    }
    walk(base, size as u64, &pe);
}

fn walk(base: u64, size: u64, pe: &crate::exec::executable::PeFile) {
    use crate::exec::image::*;
    let image = Mapped { base, size };
    for i in image.imports(pe.import_dir).unwrap_or_default() {
        assert!(i.name.chars().count() <= 512);
    }
    for name in ["alpha", "beta", ""] {
        image.export_by_name(pe.export_dir, name);
    }
    for ordinal in [1, 2, 3, 0xFFFF] {
        image.export_by_ordinal(pe.export_dir, ordinal);
    }
    if let Ok(Some(t)) = image.tls() {
        // What the loader does with it: writes the index, copies the template.
        if t.index != 0 {
            unsafe { core::ptr::write_unaligned(t.index as *mut u32, 7) };
        }
        if t.end > t.start {
            let mut copy = vec![0u8; (t.end - t.start) as usize];
            unsafe { core::ptr::copy_nonoverlapping(t.start as *const u8, copy.as_mut_ptr(), copy.len()) };
        }
    }
    // An import's slot, wherever its table says.
    for at in [0, pe.import_dir as u64, size.wrapping_sub(8), size, u64::MAX] {
        image.set_u64(at, image.u64(at).unwrap_or(0));
    }
}

// -----| disks |-----

/// Read everything on a volume the way the desktop's file list, a copy and
/// a program do: list, stat, whole files, pieces of open ones.
fn read_volume(fs: &dyn FileSystem, dev: &dyn BlockDevice) {
    fs.total_bytes();
    fs.free_bytes(dev);
    let mut dirs = vec![(String::from("/"), 0)];
    let mut left = 24;
    while let Some((dir, depth)) = dirs.pop() {
        let Ok(list) = fs.list_dir(dev, &dir) else { continue };
        for e in list.into_iter().take(8) {
            if left == 0 {
                return;
            }
            left -= 1;
            let path = format!("{}/{}", dir.trim_end_matches('/'), e.name);
            fs.stat(dev, &path);
            if e.file_type == FileType::Directory {
                if depth < 3 {
                    dirs.push((path, depth + 1));
                }
                continue;
            }
            let _ = fs.read_file(dev, &path);
            if let Ok(mut f) = fs.open_file(dev, &path) {
                let mut buf = [0u8; 700];
                for off in [0, 1, 511, f.size.saturating_sub(3), f.size, u64::MAX] {
                    let n = fs.read_at(dev, &mut f, off, &mut buf).unwrap_or(0);
                    assert!(n <= buf.len());
                }
            }
        }
    }
}

/// And change it: a file system written to can have been damaged elsewhere.
/// `old` is a file on it, `folder` a folder.
fn change_volume(fs: &dyn FileSystem, dev: &dyn BlockDevice, old: &str, folder: &str) {
    let _ = fs.write_file(dev, "/A new file.txt", &[1; 1500]);
    let _ = fs.write_file(dev, old, &[2; 100]);
    let _ = fs.create_dir(dev, &format!("{folder}/sub"));
    let _ = fs.rename(dev, old, &format!("{folder}/moved.txt"));
    if let Ok(mut f) = fs.open_file(dev, "/A new file.txt") {
        let _ = fs.write_at(dev, &mut f, 1400, &[3; 700]);
        let _ = fs.set_len(dev, &mut f, 10);
        let _ = fs.sync(dev, &mut f);
    }
    let _ = fs.delete_file(dev, "/A new file.txt");
    let _ = fs.delete_file(dev, folder);
}

pub fn ntfs(d: &[u8]) {
    let Some(dev) = Sparse::from_input(d) else { return };
    if let Some(fs) = crate::fs::ntfs::detect(&dev) {
        read_volume(&*fs, &dev);
    }
}

pub fn exfat(d: &[u8]) {
    let Some(dev) = Sparse::from_input(d) else { return };
    if let Some(fs) = crate::fs::exfat::detect(&dev) {
        read_volume(&*fs, &dev);
        // Writing turned on, as an administrator does for a stick.
        images::exfat_checksum(&dev);
        let _ = fs.begin_writes(&dev, dev.sectors);
        change_volume(&*fs, &dev, "/two clusters, long name.txt", "/folder");
        read_volume(&*fs, &dev);
    }
}

fn fat_seeds() -> Vec<Vec<u8>> {
    vec![images::fat(200, 1).to_input(), images::fat(5000, 1).to_input(), images::fat(66000, 1).to_input()]
}

pub fn fat(d: &[u8]) {
    let Some(dev) = Sparse::from_input(d) else { return };
    let Some((fs, _)) = crate::fs::fat::detect(&dev) else { return };
    read_volume(&*fs, &dev);
    change_volume(&*fs, &dev, "/SHORT.TXT", "/Folder with a long name");
    read_volume(&*fs, &dev);
}

fn disk_seeds() -> Vec<Vec<u8>> {
    vec![images::partitioned(false).to_input(), images::partitioned(true).to_input(), images::fat(200, 1).to_input()]
}

pub fn disk(d: &[u8]) {
    use crate::fs::block::*;
    let Some(dev) = Sparse::from_input(d) else { return };
    let sectors = dev.sectors;
    forget_disks();
    let disk = Disk::new(Box::new(images::DiskOf(dev)), String::from("test"), sectors);
    for p in read_partitions(&disk) {
        assert!(p.start.checked_add(p.sectors).is_some_and(|e| e <= sectors), "a partition past the disk's end");
        let part = Partition { disk: disk.clone(), start: p.start, sectors: p.sectors };
        open_veilos_volume(&part);
        let mut b = [0u8; 512];
        part.read_sectors(p.sectors.wrapping_sub(1), 1, b.as_mut_ptr() as u64);
    }
    forget_disks();
}

// -----| Windows' files |-----

const INF_WORDS: &[&str] = &[
    "[Version]", "[Manufacturer]", "[Strings]", "[", "]", "=", ",", "%", "%13%", "%name%", "\"", "\"\"", "\\", "\\\n", ";", "\n", "NTamd64", ".NTamd64", ".Services", ".HW",
    "AddReg=", "DelReg=", "AddService=", "HKR,", "HKLM,", "0x00010000", "0x00010001", "0x00010008", "0x2000", "-1", "ServiceBinary=", "DriverVer=",
];

const INF: &str = "[Version]\nSignature=\"$Windows NT$\"\nProvider=%name%\nDriverVer=01/02/2026,1.2.3.4\n[Manufacturer]\n%name%=Models,NTamd64,NTx86\n\
[Models.NTamd64]\n%dev%=Install,PCI\\VEN_10DE&DEV_1382,PCI\\VEN_10DE\n[Install.NTamd64]\nAddReg=Reg,Reg2 ; both\nDelReg=Del\n[Install.NTamd64.HW]\nAddReg=Reg2\n\
[Install.NTamd64.Services]\nAddService=test,0x2,Svc\n[Svc]\nDisplayName=%name%\nServiceType=1\nStartType=3\nErrorControl=1\nServiceBinary=%13%\\test.sys\nAddReg=Reg\n\
[Reg]\nHKR,,Value,0x00010001,1\nHKR,Sub,Bin,1,01,02, \\\n 03\nHKR,,Multi,0x00010008,\"a\",\"b\"\"c\"\nHKLM,SOFTWARE\\Test,Text,,\"%name% 100%%\"\n[Reg2]\nHKR,,Expand,0x00020000,%12%\\x\nHKR,Gone,,0x10\n\
[Del]\nHKR,,Old\nHKR,OldKey\n[Strings]\nname=\"A name\"\ndev=\"A device\"\n";

fn inf_seeds() -> Vec<Vec<u8>> {
    vec![INF.into()]
}

pub fn inf(d: &[u8]) {
    use crate::nt::ntos::inf::*;
    images::files(&[("/drv/test.inf", d), ("/drv/other.inf", d)]);
    crate::nt::registry::restart();
    let ids = [String::from("PCI\\VEN_10DE&DEV_1382"), String::from("PCI\\VEN_10DE")];
    for sys in ["/drv/test.sys", "/drv/third.sys"] {
        if let Some((path, text)) = find_for(sys) {
            if install_service("test", &path, &text, &ids).is_some() {
                install_device("test", &ids, r"HKLM\SYSTEM\Class\0000", r"HKLM\SYSTEM\Enum\PCI\0");
            }
        }
    }
    forget("test");
}

fn regfile_seeds() -> Vec<Vec<u8>> {
    // What the kernel itself writes for a new system.
    images::files(&[]);
    crate::nt::registry::restart();
    crate::nt::registry::kernel_key(r"HKLM\SOFTWARE\Test", true);
    crate::nt::registry::tick(10_000);
    vec![images::file("/etc/registry.dat").expect("the registry's file"), b"VREG1\0\0\0\0\0\0\0\0\0\0\0\0".to_vec()]
}

pub fn regfile(d: &[u8]) {
    use crate::nt::registry::*;
    images::files(&[("/etc/registry.dat", d)]);
    restart();
    // Whatever was in the file, there is a registry, it can be changed, and
    // what is written is read again.
    assert_eq!(kernel_key(r"HKLM\SOFTWARE\Host tests", true).is_some(), true);
    assert!(kernel_set(r"HKLM\SOFTWARE\Host tests", "v", 1, vec![1, 2, 3]));
    fn all(path: &str, left: &mut u32) {
        kernel_values(path);
        for k in kernel_subkeys(path).unwrap_or_default() {
            if *left == 0 {
                return;
            }
            *left -= 1;
            all(&format!(r"{path}\{k}"), left);
        }
    }
    all("HKLM", &mut 100);
    tick(10_000);
    restart();
    assert_eq!(kernel_get(r"HKLM\SOFTWARE\Host tests", "v"), Some((1, vec![1, 2, 3])));
}

fn regcalls_seeds() -> Vec<Vec<u8>> {
    let call = |op: u8, key: u8, flags: u8, name: &[u8], data: &[u8]| [&[op, key, flags, name.len() as u8, data.len() as u8][..], name, data].concat();
    vec![[
        call(2, 2, 0, b"SOFTWARE\\Mine\\Deep", b""), call(5, 8, 1, b"value", b"some data"), call(4, 8, 0, b"VALUE", b""), call(9, 8, 0, b"", b""), call(10, 8, 0, b"", b""),
        call(1, 2, 0, b"software", b""), call(8, 9, 0, b"", b""), call(12, 9, 0, b"Mine", b"n\0e\0w\0"), call(7, 9, 1, b"new", b""), call(6, 8, 0, b"value", b""), call(3, 8, 0, b"", b""), call(11, 2, 0, b"", b""),
    ].concat()]
}

/// A program's registry system calls: each op, on a predefined key or a
/// handle an earlier call gave.
pub fn regcalls(d: &[u8]) {
    use crate::nt::registry::*;
    use nt_abi::reg::RegCall;
    images::files(&[]);
    restart();
    let mut b = Bytes(d);
    let mut handles: Vec<u64> = (0..8).map(|i| 0x8000_0000 + i).collect();
    while !b.0.is_empty() {
        let (op, key, flags) = (b.u8() as u32 % 14, b.u8() as usize, b.u8() as u32);
        let (n, len) = (b.u8() as usize, b.u8() as usize);
        // A long name from a short input: its bytes over and over.
        let times = if flags & 0x80 != 0 { 64 } else { 1 };
        let name: Vec<u16> = b.take(n).iter().map(|&c| c as u16).collect::<Vec<_>>().repeat(times);
        let mut data = b.take(len).to_vec();
        data.resize(len.next_multiple_of(2), 0);
        // Read as characters by RENAME.
        let mut data: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let mut out_name = [0u16; 64];
        let mut c = RegCall {
            op, flags: flags & 1, key: handles[key % handles.len()], name: name.as_ptr() as u64, name_len: name.len() as u32, kind: 1,
            data: data.as_mut_ptr() as u64, data_len: if op == nt_abi::reg::RENAME { len as u32 / 2 } else { len as u32 }, index: flags >> 1,
            out_name: out_name.as_mut_ptr() as u64, out_name_cap: 64, ..RegCall::default()
        };
        if call(1, &mut c as *mut RegCall as u64, &|_, _| true) == 0 && matches!(op, 1 | 2) {
            handles.push(c.out_key);
        }
    }
    process_exited(1);
    tick(10_000);
}

// -----| scripts |-----

const VSH_WORDS: &[&str] = &[
    "var ", "x", " = ", ";", ": int", ": element.button", ": list", ": object", "{", "}", "(", ")", "[", "]", ",", ".", "if ", "if(", "else ", "else if ", "for i in ", "return ", "break;", "continue;",
    "function f(a) {", "f(", "on_event start {", "on_event key(k=\"A\", v) {", "import \"a\";", "set ACCENT = ", "add element.button(", "on_click: {", "...", "\"", "\"{x}\"", "\\\"", "+", "-", "*", "/", "%",
    "==", "!=", "<=", " and ", " or ", " not ", "!", "1", "0", "1.5", "9223372036854775807", "#ff0000", "true", ".append(", ".remove(", ".clear()", ".len()", ".contains(", "format(float, ", "format(int, ", "len(", "/*", "//", "\n",
];

fn vsh_seeds() -> Vec<Vec<u8>> {
    let all = "import \"lib\";\nvar n: int = 3; var l = [1, 2.5, \"s\", #ff0000, {a: 1, b: (1, 2)}];\nvar b: element.button = { x: n * 2, text: \"n is {n + 1}\", on_click: { n = n + 1; } };\n\
function f(a, c) { if a > 2 and not (c == 1) { return a; } else if a { l.append(a); } else { return; } for i in l { if i == 2 { break; } continue; } return {a}{c}; }\n\
on_event start { var r = add element.button(b, x: 5); print(r[window_id], f(n, 1)); l[0] = -n; l[4].a = 9; }\non_event key(k = \"A\", v) { set ACCENT = #00ff00; print(v); }\n\
print(format(float, 1.5, 3), format(int, 2), len(l), if(n > 1, \"yes\", \"no\"), \"a\" + 1, 7 % 4, 7.5 / 2, l.contains(2.5), {...{z: 1}, y: 2});\n";
    let grow = "var s = \"ab\"; var l = [1];\nfor i in (1,2,3,4,5) { s = s + s; l = l + l; }\nprint(len(s), l.len(), s[1]);\n";
    vec![all.into(), grow.into(), std::fs::read(repo("storage/THEMES/DARK.VSH")).unwrap(), std::fs::read(repo("storage/tests/ui_demo/ui.vsh")).unwrap()]
}

/// A file of the repository.
pub fn repo(path: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(path)
}

pub fn vsh(d: &[u8]) {
    use crate::vsh::vsh_lang::*;
    struct Desk(u32);
    impl Host for Desk {
        fn set_system(&mut self, _: &str, v: &VValue) -> Result<(), String> {
            v.to_display();
            Ok(())
        }
        fn call(&mut self, name: &str, args: &[CallArg]) -> Option<Result<VValue, String>> {
            for a in args {
                a.value.to_display();
            }
            (name == "print").then_some(Ok(VValue::None))
        }
        fn add_element(&mut self, _: &str, _: &ElementDef, _: &[CallArg], _: &[(String, Result<VValue, String>)]) -> Result<VValue, String> {
            self.0 += 1;
            Ok(VValue::Ref(self.0))
        }
        fn snapshot_key(&self, k: &str) -> bool {
            k == "x"
        }
        fn element_prop(&mut self, id: u32, _: &str) -> Result<VValue, String> {
            Ok(VValue::Integer(id as i64))
        }
        fn read_file(&mut self, path: &str) -> Result<String, String> {
            Ok(if path == "a" { "import \"b\"; var from_a = 1;".into() } else { "var from_lib = 2;".into() })
        }
    }
    let text = String::from_utf8_lossy(d);
    let (mut i, mut host) = (Interp::new(), Desk(0));
    i.load("test", &text, &mut host);
    let payload: BTreeMap<String, VValue> = [("k".into(), VValue::String("A".into())), ("v".into(), VValue::Integer(1))].into();
    i.trigger("start", None, &payload, &mut host);
    i.trigger("key", None, &payload, &mut host);
    i.load("test", &text, &mut host);
    i.unload("test");
}

// -----| data |-----

fn compress_seeds() -> Vec<Vec<u8>> {
    use crate::sys::compression::*;
    let text = b"pub fn main() { return \"value\": \"name\"; } // [INFO] 2026-12-23        end".repeat(4);
    vec![[&[0], &text[..]].concat(), [&[1], &huffman_encode(&text)[..]].concat(), [&[2], &lz4_compress(&text)[..]].concat(), [&[3], &dict_encode(&text)[..]].concat(), [&[4], &text[..]].concat()]
}

pub fn compress(d: &[u8]) {
    use crate::sys::compression::*;
    let Some((&what, d)) = d.split_first() else { return };
    match what % 5 {
        0 => {
            assert_eq!(dict_decode(&dict_encode(d)), d, "dictionary");
            assert_eq!(huffman_decode(&huffman_encode(d)).as_deref(), Some(d), "Huffman");
            assert_eq!(lz4_decompress(&lz4_compress(d)).as_deref(), Some(d), "LZ4");
        }
        1 => drop(huffman_decode(d)),
        2 => drop(lz4_decompress(d)),
        3 => drop(dict_decode(d)),
        _ => {
            // One store for all: a chunk another config stored is shared.
            let mut p = CompressionPipeline::new();
            for config in [LayerConfig::default_text(), LayerConfig::default_binary(), LayerConfig::fast(), LayerConfig { transforms: vec![3, 1, 2, 4], dict_enabled: true, huffman_enabled: false, chunk_size: 100 }] {
                let i = p.compress(d, "test", &config);
                assert_eq!(p.decompress(i).as_deref(), Some(d), "pipeline {:?}", config.transforms);
            }
        }
    }
}

fn text_seeds() -> Vec<Vec<u8>> {
    use crate::userland::text_encoding::*;
    let t = "First line\r\nzweite Zeile äöü €\n\nend";
    let mut out: Vec<Vec<u8>> = [Encoding::Utf8, Encoding::Utf8Bom, Encoding::Utf16Le, Encoding::Utf16Be, Encoding::Ansi].iter().map(|&e| encode(t, e).unwrap()).collect();
    out.push(t.encode_utf16().flat_map(|c| c.to_le_bytes()).collect());
    out
}

pub fn text(d: &[u8]) {
    use crate::userland::{text_buffer::TextBuffer, text_encoding::*};
    for n in [d.len(), d.len() / 2, d.len().saturating_sub(1)] {
        decode_part(&d[..n], true);
    }
    if let Some((s, enc)) = decode(d) {
        // Written back it is the same file (but for a missing byte order mark).
        let back = encode(&s, enc).expect("a text read in an encoding can be written in it");
        assert_eq!(decode(&back), Some((s.clone(), enc)));
        if back.len() == d.len() {
            assert_eq!(back, d);
        }
    }
    // The editor's buffer, against a plain list of characters.
    let mut b = Bytes(d);
    let (mut buf, mut plain) = (TextBuffer::new(), Vec::<char>::new());
    while !b.0.is_empty() {
        let (what, at, n) = (b.u8(), b.u16() as usize % 600, b.u8() as usize);
        if what % 3 != 0 {
            let s = String::from_utf8_lossy(b.take(n % 40)).into_owned();
            let p = at.min(plain.len());
            assert_eq!(buf.insert(at, &s), s.chars().count());
            plain.splice(p..p, s.chars());
        } else {
            buf.remove(at, at + n);
            let hi = (at + n).min(plain.len());
            plain.drain(at.min(hi)..hi);
        }
        assert_eq!(buf.len(), plain.len());
    }
    assert!(buf.chars(0, usize::MAX).eq(plain.iter().copied()));
    let starts: Vec<usize> = std::iter::once(0).chain(plain.iter().enumerate().filter(|(_, c)| **c == '\n').map(|(i, _)| i + 1)).collect();
    assert_eq!(buf.line_count(), starts.len());
    for (l, &s) in starts.iter().enumerate() {
        assert_eq!((buf.line_start(l), buf.line_of(s)), (s, l));
        assert!(buf.line_end(l) >= s);
    }
}

fn timezone_seeds() -> Vec<Vec<u8>> {
    vec![b"VTZ1\nzone=GMT Standard Time\nrtc=local\n\xEA\x07\x0C\x17\x0C\x22\x38".to_vec(), b"VTZ1\nzone=AUS Eastern Standard Time\nrtc=utc\n\xEA\x07\x01\x01\x00\x00\x00".to_vec()]
}

/// The file kept in /etc, and whatever the clock chip answers.
pub fn timezone(d: &[u8]) {
    use crate::gui::ui_runtime::DateTime;
    use crate::sys::timezone::*;
    crate::nt::registry::restart();
    let (cfg, clock) = d.split_at(d.len().saturating_sub(7));
    images::files(&[("/etc/timezone.cfg", cfg)]);
    load();
    let mut b = Bytes(clock);
    let raw = DateTime { year: b.u16(), month: b.u8(), day: b.u8(), hour: b.u8(), minute: b.u8(), second: b.u8() };
    let utc = utc_from_rtc(&raw);
    local_from_rtc(&raw);
    bias_now(utc);
    let local = utc_to_local(utc);
    let back = local_to_utc(local);
    // Only in the hour daylight time repeats can it be the other one.
    assert!((back - utc).abs() <= 3600, "{raw:?}: {utc} is {local} is {back}");
    let _ = set_clock(&raw);
    notice_local(utc - secs_of(&raw), utc);
    if (2000..=2099).contains(&date_of(utc).year) {
        put_right(utc);
    }
}

fn ntp_seeds() -> Vec<Vec<u8>> {
    let mut p = [0u8; 48];
    (p[0], p[1]) = (0x24, 3);
    (p[24], p[32], p[40]) = (0, 0xEE, 0xEE);
    vec![p.to_vec()]
}

/// A time server's answer: nonsense may give a wrong time, never a crash.
fn ntp(d: &[u8]) {
    let mut nonce = [0u8; 8];
    if let Some(n) = d.get(24..32) {
        nonce.copy_from_slice(n);
    }
    let took = d.first().copied().unwrap_or(0) as i64;
    if let Some(utc) = crate::ntp::answer(d, &nonce, took) {
        // 1968 to 2104, in milliseconds since 1601.
        assert!((11_580_000_000_000..15_900_000_000_000).contains(&utc), "{utc}");
    }
    assert_eq!(crate::ntp::answer(d, &nonce.map(|b| !b), took), None);
}

fn sys_kept_seed() -> Vec<u8> {
    crate::security::kept::seal("# VEILOS users v2\n@setup=done\nuser=ann\tuid=1000\n").into_bytes()
}

/// A file from a damaged disk: what opens with a checksum is what was sealed.
pub fn kept(d: &[u8]) {
    use crate::security::kept::{open, seal};
    if let Some(text) = open(d, |_| false) {
        assert_eq!(seal(&text).as_bytes(), d);
    }
    open(d, |_| true);
}

// -----| getting a browser |-----

pub const BRAVE_SHA256: &[u8] = include_bytes!("../../rig/brave/brave-v1.101.68-win32-x64.zip.sha256");
pub const BRAVE_ASC: &[u8] = include_bytes!("../../rig/brave/brave-v1.101.68-win32-x64.zip.sha256.asc");
pub const BRAVE_KEYS: &str = include_str!("../../../src/sys/browser/brave_keys.txt");

fn browser_seeds() -> Vec<Vec<u8>> {
    vec![BRAVE_ASC.to_vec(), BRAVE_SHA256.to_vec(), b"https://x/releases/tag/v1.101.68".to_vec(), b"VEILOS browser 1\nversion=1.2.3\ninstalled=5\nend\n".to_vec(), b"5 1.2.3\n".to_vec()]
}

/// Whatever a server sends: nothing is a signature of another text.
pub fn browser(d: &[u8]) {
    use crate::sys::browser::{pgp, release::*};
    static KEYS: std::sync::LazyLock<Vec<pgp::Key>> = std::sync::LazyLock::new(|| pgp::keys(BRAVE_KEYS).unwrap());
    assert!(pgp::verify(b"another text", d, &KEYS).is_err());
    checksum(d, "brave-v1.101.68-win32-x64.zip");
    if let Some(r) = Record::parse(d) {
        assert_eq!(Record::parse(r.text().as_bytes()), Some(r));
    }
    if let Some(a) = Asked::parse(d) {
        assert_eq!(Asked::parse(a.text().as_bytes()), Some(a));
    }
    if let Ok(page) = std::str::from_utf8(d) {
        if let Some(v) = Version::from_page("https://x/releases/", page) {
            assert_eq!(page, format!("https://x/releases/tag/v{v}"));
        }
        pgp::keys(page);
    }
}

// -----| devices |-----

fn wpa_seeds() -> Vec<Vec<u8>> {
    // RFC 3394 4.1's key and ciphertext; then a GTK KDE among others.
    let mut a: Vec<u8> = (0..16).collect();
    a.extend([0x1F, 0xA6, 0x8B, 0x0A, 0x81, 0x12, 0xB4, 0x47, 0xAE, 0xF3, 0x4B, 0xD8, 0xFB, 0x5A, 0x7B, 0x82, 0x9D, 0x3E, 0x86, 0x23, 0x71, 0xD2, 0xCF, 0xE5]);
    let mut b = vec![0x30, 2, 1, 0, 0xDD, 22, 0x00, 0x0F, 0xAC, 0x01, 1, 0];
    b.extend([0x42; 16]);
    b.extend([0xDD, 0, 0, 0]);
    // Messages 1 and 3 of the handshake, then a new group key.
    let mut c = Vec::new();
    for (how, info, replay, data) in [(1u8, 0x008Au16, 1u8, &[][..]), (2, 0x13CA, 2, &b[4..]), (2, 0x1382, 3, &b[4..])] {
        c.push(how);
        c.extend(info.to_le_bytes());
        c.extend([replay, data.len() as u8]);
        c.extend_from_slice(data);
    }
    // The same of WPA3's, whose message 3 has the beacon's elements and the
    // management frames' key.
    let mut k = b.clone();
    k.extend([0xDD, 28, 0x00, 0x0F, 0xAC, 0x09, 4, 0, 1, 0, 0, 0, 0, 0]);
    k.extend([0x24; 16]);
    k.resize(k.len().next_multiple_of(8), 0);
    let mut e = Vec::new();
    for (how, info, replay, data) in [(1u8, 0x0088u16, 1u8, &[][..]), (2, 0x13C8, 2, &k[..])] {
        e.push(how);
        e.extend(info.to_le_bytes());
        e.extend([replay, data.len() as u8]);
        e.extend_from_slice(data);
    }
    e.push(1);
    vec![a, b, c, e]
}

/// The access point's side of a handshake, for the station's to answer.
pub struct AccessPoint {
    pub keys: crate::drivers::net::wpa::Ptk,
    pub station: crate::drivers::net::wpa::Handshake,
    akm: crate::drivers::net::wpa::Akm,
}

pub const ANONCE: [u8; 32] = [0xA5; 32];

impl AccessPoint {
    pub fn new(akm: crate::drivers::net::wpa::Akm) -> Self {
        use crate::drivers::net::wpa::*;
        // As pmk() gives for "password" at "IEEE"; its 4096 rounds each time would be most of a run.
        let (pmk, ap, us, snonce) = ([0xF4; 32], [2; 6], [4; 6], [0x5A; 32]);
        AccessPoint { keys: ptk(akm, &pmk, &ap, &us, &ANONCE, &snonce), station: Handshake::new(akm, pmk, ap, us, snonce, vec![0x30, 2, 1, 0], vec![0x30, 2, 1, 0]), akm }
    }

    /// RFC 3394 AES key wrap, the other way of wpa.rs's aes_unwrap.
    pub fn wrap(&self, data: &[u8]) -> Vec<u8> {
        use aes::cipher::{BlockEncrypt, KeyInit, generic_array::GenericArray};
        let cipher = aes::Aes128::new(GenericArray::from_slice(&self.keys.kek));
        let mut a = [0xA6u8; 8];
        let mut r: Vec<[u8; 8]> = data.chunks_exact(8).map(|c| c.try_into().unwrap()).collect();
        let n = r.len();
        for j in 0..6 {
            for (i, block) in r.iter_mut().enumerate() {
                let mut b = GenericArray::clone_from_slice(&[a, *block].concat());
                cipher.encrypt_block(&mut b);
                a = (u64::from_be_bytes(b[..8].try_into().unwrap()) ^ (n * j + i + 1) as u64).to_be_bytes();
                block.copy_from_slice(&b[8..]);
            }
        }
        [&a[..], &r.concat()].concat()
    }

    pub fn frame(&self, info: u16, replay: u64, data: &[u8]) -> Vec<u8> {
        crate::drivers::net::wpa::eapol_key(self.akm, info & !7, replay, &ANONCE, data, &self.keys.kck)
    }
}

/// Frames from the air: as they are, or from one who knows the password (a
/// right MIC, and key data wrapped with the right key).
fn wpa_frames(d: &[u8]) {
    use crate::drivers::net::wpa::{mic_ok, Akm};
    // The last byte says which of the two it is.
    let akm = if d.last().is_some_and(|b| b & 1 != 0) { Akm::Sae } else { Akm::Psk };
    let mut ap = AccessPoint::new(akm);
    let mut b = Bytes(d);
    while !b.0.is_empty() {
        let (how, info, replay, n) = (b.u8(), b.u16(), b.u8() as u64, b.u8() as usize);
        let data = b.take(n);
        let mut f = match how % 4 {
            0 => data.to_vec(),
            1 => ap.frame(info, replay, data),
            _ => ap.frame(info, replay, &ap.wrap(data)),
        };
        if how & 0x80 != 0 {
            // Cut short, or with a length that isn't so.
            f.truncate(n);
        }
        if let Some(s) = ap.station.handle(&f) {
            if let Some(r) = &s.reply {
                assert!(mic_ok(akm, r, &ap.keys.kck) || info & 0x100 == 0, "{}", s.what);
            }
            assert!(s.tk.is_none_or(|k| k == ap.keys.tk), "a key that isn't the access point's");
        }
    }
}

pub fn wpa(d: &[u8]) {
    use crate::drivers::net::wpa::*;
    wpa_frames(d);
    if let Some((id, key)) = find_gtk(d) {
        assert!(id < 4 && key.len() <= d.len());
    }
    find_igtk(d);
    if d.len() >= 16 {
        let kek = d[..16].try_into().unwrap();
        aes_unwrap(&kek, &d[16..]);
        mic(Akm::Psk, &kek, d);
        mic(Akm::Sae, &kek, d);
        // As long a PRF as 802.11 has (PRF-512).
        assert_eq!(prf(&kek, b"label", d, d[0] as usize % 65).len(), d[0] as usize % 65);
    }
}

fn wifi_frames_seeds() -> Vec<Vec<u8>> {
    // A WPA3 network's beacon.
    let mut b = vec![0u8; 37];
    b[1] = 0x80;
    b.extend([0, 1, 65, 3, 1, 6, 48, 26, 1, 0, 0, 0x0F, 0xAC, 4, 1, 0, 0, 0x0F, 0xAC, 4, 1, 0, 0, 0x0F, 0xAC, 8, 0xC0, 0, 0, 0, 0, 0x0F, 0xAC, 6, 244, 1, 0x20]);
    // Sent off, signed; a question; an answer to a WPA3 commit.
    let mut d = vec![1u8];
    d.extend([0xC0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
    d.extend([2; 12]);
    d.extend([0, 0, 2, 0, 76, 16, 4, 0, 5, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]);
    let q = vec![2, 8, 0, 1, 2];
    let mut c = vec![3, 98, 3, 0, 1, 0, 0, 0, 19, 0];
    c.extend([1; 96]);
    vec![b, d, q, c]
}

/// What an access point, or anyone near, can send while joining and after.
fn wifi_frames(d: &[u8]) {
    use crate::drivers::net::{bss::*, pmf::Guard, sae, wifi_saved::{Band, Secret}};
    let Some((&kind, d)) = d.split_first() else { return };
    match kind % 4 {
        0 if d.len() >= 36 => {
            let b = Bss::from_frame(d, -50, 6);
            assert!(b.hidden() == b.ssid.iter().all(|&c| c == 0));
            for s in [Secret::Open, Secret::Key([1; 32]), Secret::Wpa3(b"password".to_vec())] {
                let Ok(a) = security_for(&b, &s) else { continue };
                // Never with less than it was kept with.
                assert_eq!(a.akm.is_none(), s == Secret::Open);
                assert!(a.keep == s);
                assoc_request(&b, &a.ours);
            }
            hidden_ways(&[b.clone()], Band::Any, &[]);
            ways_in(&[b.clone()], &b.ssid, Band::Any, &[]);
        }
        1 => {
            let mut g = Guard::default();
            g.set((4, [0; 6], [7; 16]));
            // Not signed with the key: never believed.
            assert!(!g.believe(d, false, 5));
            g.tick(6);
        }
        2 => {
            let mut g = Guard::default();
            g.believe(&[0; 26], false, 5);
            g.action(d, true);
            assert!(g.action(d, false).is_none());
        }
        _ => {
            try_again_after(d);
            // Answers one after the other: no key comes of what isn't sound.
            struct Said<'a>(&'a [u8], u32);
            impl sae::Air for Said<'_> {
                fn send(&mut self, _: &[u8]) -> Result<(), String> { Ok(()) }
                fn next(&mut self, _: u64) -> Result<Option<Vec<u8>>, String> {
                    self.1 += 1;
                    assert!(self.1 < 100, "it goes on for ever");
                    let Some((&n, rest)) = self.0.split_first() else { return Ok(None) };
                    let (now, later) = rest.split_at(rest.len().min(n as usize + 8));
                    self.0 = later;
                    Ok(Some(now.to_vec()))
                }
            }
            let mut n = 2u8;
            let mut random = |b: &mut [u8]| { n += 1; b.fill(n) };
            let pwe = p256::ProjectivePoint::GENERATOR;
            assert!(sae::authenticate(&mut Said(d, 0), pwe, kind & 4 != 0, &mut random).is_err());
        }
    }
}

/// A router's elements, 802.11n and ac at 80 MHz on channel 100.
fn wifi_modes_seeds() -> Vec<Vec<u8>> {
    let mut v = vec![100, 45, 26, 0xEF, 0x09, 0x17, 0xFF, 0xFF];
    v.resize(3 + 26, 0);
    v.extend([61, 22, 100, 5]);
    v.resize(v.len() + 20, 0);
    v.extend([221, 7, 0, 0x50, 0xF2, 2, 1, 1, 0, 191, 12, 0xB2, 1, 0x80, 3, 0xFA, 0xFF, 0, 0, 0xFA, 0xFF, 0, 0, 192, 5, 1, 106, 0, 0, 0]);
    vec![v]
}

fn wifi_modes(d: &[u8]) {
    use crate::drivers::net::{ampdu, ht, rates};
    let Some((&channel, rest)) = d.split_first() else { return };
    let ours = ht::Ours { ht_cap: 0x11EE, ampdu: (3, 5), streams: 2, vht_cap: Some(0x0380_01A0) };
    let ap = ht::Elements::of(rest);
    if let Some(p) = ht::plan(&ap, channel, &ours) {
        assert!(matches!(p.width, 20 | 40 | 80));
        // Our 20 MHz is within what is used.
        assert!(p.center.abs_diff(p.primary) <= (p.width - 20) / 2);
        assert!(p.vht || p.width <= 40);
        if let Some(peer) = ht::peer(&ap, &ours, &p) {
            assert!((1..=2).contains(&peer.streams) && !peer.ht_rates.is_empty());
            let all = rates::newer(&peer, &p, true);
            assert!(all.iter().all(|r| r.streams() <= 2 && r.kbps < 900_000));
            assert!(!all.is_empty() || peer.vht.is_some());
        }
    }
    for (_, _, data) in ampdu::packets(d) {
        assert!(data.len() + 14 <= d.len());
    }
    // Numbers in any order: none handed on twice, or behind one after it.
    let mut r = ampdu::Reorder::new(channel as u16, 64);
    let (mut out, mut last) = (Vec::new(), None);
    for (now, c) in rest.chunks_exact(2).enumerate() {
        let sn = u16::from_le_bytes([c[0], c[1]]) & 0xFFF;
        match c[1] >> 4 {
            0 => r.skip_to(sn, now as u64, &mut out),
            1 => r.tick(now as u64 * 50, &mut out),
            _ => r.put(sn, sn, now as u64, &mut out),
        }
        for sn in out.drain(..) {
            assert!(last.is_none_or(|l| ampdu::before(l, sn) || l.abs_diff(sn) == 2048), "{sn} after {last:?}");
            last = Some(sn);
        }
        if c[1] >> 4 == 0 {
            last = None; // it may have gone on by half the numbers there are
        }
    }
}

/// Report descriptors: a mouse as they come from the shop (five buttons, 12
/// bits of movement, a wheel, report 1), and QEMU's.
pub const MOUSE_REPORTS: &[&[u8]] = &[
    &[
        0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x09, 0x01, 0xA1, 0x00, 0x85, 0x01, 0x05, 0x09, 0x19, 0x01, 0x29, 0x05, 0x15, 0x00, 0x25, 0x01,
        0x95, 0x05, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x03, 0x81, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x16, 0x01, 0xF8, 0x26,
        0xFF, 0x07, 0x75, 0x0C, 0x95, 0x02, 0x81, 0x06, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0xC0, 0xC0,
    ],
    &[
        0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x09, 0x01, 0xA1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x05, 0x15, 0x00, 0x25, 0x01, 0x95, 0x05,
        0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x03, 0x81, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7F,
        0x75, 0x08, 0x95, 0x03, 0x81, 0x06, 0xC0, 0xC0,
    ],
];

pub fn hid_report(d: &[u8]) {
    use crate::drivers::usb::hid_report::{Descriptor, Mouse};
    // A descriptor, and after a byte that says how long it is, a report.
    let Some((&n, d)) = d.split_first() else { return };
    let (desc, report) = d.split_at((n as usize).min(d.len()));
    let d = Descriptor::parse(desc);
    for f in &d.fields {
        assert!(f.at + f.bits <= d.bits(f.kind, f.report));
        f.size_um();
        if let Some(v) = f.get(report) {
            assert!(f.bits <= 32 && (f.at + f.bits) as usize <= report.len() * 8);
            assert!(f.min < 0 || f.bits == 32 || v >= 0);
        }
    }
    if let Some(m) = Mouse::from_descriptor(desc) {
        if let Some(r) = m.read(report) {
            assert!(r.buttons < 32 && r.wheel.abs() <= 127);
        }
    }
}

/// Two fingers in a report, no mouse; settings in feature 3; then reports.
fn touchpad_seeds() -> Vec<Vec<u8>> {
    let mut d = vec![0x05, 0x0D, 0x09, 0x05, 0xA1, 0x01, 0x85, 0x04];
    for _ in 0..2 {
        d.extend([
            0x05, 0x0D, 0x09, 0x22, 0xA1, 0x02, 0x15, 0x00, 0x25, 0x01, 0x09, 0x47, 0x09, 0x42, 0x95, 0x02, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75,
            0x06, 0x25, 0x3F, 0x09, 0x51, 0x81, 0x02, 0x05, 0x01, 0x26, 0xB8, 0x0B, 0x75, 0x10, 0x55, 0x0E, 0x65, 0x11, 0x09, 0x30, 0x46, 0xE8, 0x03,
            0x81, 0x02, 0x09, 0x31, 0x81, 0x02, 0xC0,
        ]);
    }
    d.extend([
        0x05, 0x0D, 0x09, 0x54, 0x25, 0x7F, 0x75, 0x08, 0x81, 0x02, 0x05, 0x09, 0x09, 0x01, 0x25, 0x01, 0x75, 0x08, 0x81, 0x02, 0x85, 0x03, 0x05, 0x0D,
        0x09, 0x52, 0xB1, 0x02, 0x09, 0x57, 0xB1, 0x02, 0xC0,
    ]);
    let mut out = (d.len() as u16).to_le_bytes().to_vec();
    out.extend(d);
    for n in 0..6u8 {
        out.extend([10, 15, 0, 4, 3, n * 9, 4, n * 30, 3, 7, n * 9, 8, n * 30, 3, 2, 0]);
    }
    vec![out]
}

/// A touchpad that says anything: how long its report descriptor is, that,
/// and then for each report how long after the last it comes, and what a
/// read of it gives.
pub fn touchpad(d: &[u8]) {
    use crate::drivers::touchpad::{device::{Device, Said}, gestures::{Gestures, Settings}, Bus};
    struct Anything<'a> {
        desc: &'a [u8],
        reports: Bytes<'a>,
    }
    impl Bus for Anything<'_> {
        fn transfer(&mut self, send: &[u8], receive: &mut [u8]) -> Result<(), &'static str> {
            let said: &[u8] = match send {
                [0x20, 0] => &[30, 0, 0, 1, self.desc.len() as u8, (self.desc.len() >> 8) as u8, 0x21, 0, 0x24, 0, 32, 0, 0, 0, 0, 0, 0x25, 0, 0x26, 0],
                [0x21, 0] => self.desc,
                [] => {
                    let r = self.reports.0;
                    self.reports.take(r.first().map_or(0, |n| (*n as usize).clamp(2, 32)))
                }
                _ => return Ok(()),
            };
            receive.fill(0);
            for (to, b) in receive.iter_mut().zip(said) {
                *to = *b;
            }
            Ok(())
        }
        fn sleep_ms(&mut self, _: u64) {}
    }
    let mut b = Bytes(d);
    let n = b.u16() as usize;
    let desc = b.take(n);
    let Ok(mut t) = Device::new(Anything { desc, reports: Bytes(&[]) }, 0x20) else { return };
    t.bus().reports = b;
    let mut g = Gestures::new(t.size());
    let mut now = 0;
    while !t.bus().reports.0.is_empty() {
        now += t.bus().reports.u8() as u64;
        g.settings = Settings { speed: [8, 32, 112][now as usize % 3], page_follows: now & 4 == 0, tap: now & 8 == 0 };
        let mut said: Vec<_> = t.look(now).0.iter().filter_map(|s| match s {
            Said::Fingers(f) => Some(g.frame(f)),
            Said::Mouse(_) => None,
        }).collect();
        if said.is_empty() {
            said.push(g.quiet(now));
        }
        // No more than across the largest pad (400 mm) at its fastest, 30
        // pixels a millimetre at the usual speed (32); and no more scrolling
        // than its height.
        let most = 400 * 30 * g.settings.speed / 32 + 1;
        assert!(said.iter().all(|s| s.dx.abs() <= most && s.dy.abs() <= most && s.scroll.abs() <= 6_000), "speed {}: {said:?}", g.settings.speed);
    }
    // Left alone, nothing stays pressed.
    for _ in 0..3 {
        now += 300;
        g.quiet(now);
    }
    assert!(!g.busy());
}

pub fn sbc(d: &[u8]) {
    use crate::drivers::usb::sbc::Encoder;
    let mut b = Bytes(d);
    let mut e = Encoder::new(b.u8() & 3, b.u8() & 1 != 0, b.u8() & 1 != 0, b.u8());
    let pcm: Vec<i16> = b.0.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
    for part in pcm.chunks(Encoder::SAMPLES * 2).chain([&[][..]]) {
        let mut out = Vec::new();
        e.encode(part, &mut out);
        // The bit pool the encoder is given is in the range the format has.
        if (2..=250).contains(&e.bitpool) {
            assert_eq!(out.len(), e.frame_len(), "bit pool {}", e.bitpool);
        }
    }
}

fn pci_seeds() -> Vec<Vec<u8>> {
    // A host bridge, a bridge to bus 1, and a device there with power
    // management, MSI and MSI-X; what is writable: BARs, command, bus numbers.
    let f = |class: u32, header: u8, bars: &[(usize, u32, u32)], caps: &[(u8, u8, u8)]| {
        let (mut b, mut w) = ([0u8; 256], [0u8; 256]);
        images::put32(&mut b, 0, 0x1234_8086);
        images::put32(&mut b, 8, class << 8);
        b[0x0E] = header;
        w[4] = 7;
        for &(i, v, mask) in bars {
            images::put32(&mut b, 0x10 + i * 4, v);
            images::put32(&mut w, 0x10 + i * 4, mask);
        }
        if let Some(c) = caps.first() {
            b[6] = 0x10;
            b[0x34] = c.0;
        }
        for &(at, id, next) in caps {
            b[at as usize] = id;
            b[at as usize + 1] = next;
        }
        if header & 1 != 0 {
            b[0x19] = 1;
            b[0x1A] = 1;
        }
        [b, w].concat()
    };
    let mut d = vec![3u8];
    for (bdf, bytes) in [
        (0x0000u16, f(0x060000, 0, &[], &[])),
        (0x0008, f(0x060400, 1, &[], &[])),
        (0x0100, f(0x030000, 0, &[(0, 0xF000_0000, 0xFF00_0000), (1, 0xE000_000C, 0xF000_0000), (2, 0, u32::MAX), (5, 0xD001, 0xFF80)], &[(0x60, 1, 0x68), (0x68, 5, 0xB0), (0xB0, 0x11, 0)])),
    ] {
        d.extend(bdf.to_le_bytes());
        d.extend(bytes);
    }
    vec![d]
}

/// The configuration spaces of what is plugged in: count, then for each its
/// bus/device/function, 256 bytes, and which bits a write changes.
pub fn pci(d: &[u8]) {
    use crate::hal::pci::*;
    x86_64::config::reset();
    let mut b = Bytes(d);
    for _ in 0..b.u8() % 8 {
        let bdf = b.u16();
        let mut f = x86_64::config::Function { bytes: [0; 256], writable: [0; 256] };
        for to in [&mut f.bytes, &mut f.writable] {
            let from = b.take(256);
            to[..from.len()].copy_from_slice(from);
        }
        x86_64::config::set((bdf >> 8) as u8, (bdf >> 3) as u8 & 31, bdf as u8 & 7, f);
    }
    init();
    for d in devices() {
        d.power_state();
        d.set_power_state(PowerState::D0);
        d.set_power_state(PowerState::D3hot);
        d.msi();
        d.msix();
        d.enable_msi(0x40, 0);
        d.enable_for_driver();
        open_path_to(&d);
    }
    verify_present();
    assert!(x86_64::config::accesses() < 1_000_000);
}

/// Another PC's NodeLinks message: read whole and written back the same, and
/// a mesh of what it says drawn.
fn meshmap(d: &[u8]) {
    use crate::mesh_map::*;
    let Some((under, links, n)) = decode(d) else { return };
    assert_eq!(encode(under, &links), d[..n]);
    let nodes: Vec<Node> = links.iter().enumerate().map(|(i, l)| Node {
        id: l.0,
        name: String::new(),
        role: [Role::Controller, Role::Hub, Role::Member, Role::Member][i % 4],
        label: String::new(),
        state: [State::Up, State::Asleep, State::Unpaired][l.0[0] as usize % 3],
        under: links.get(i + 1).map(|l| l.0).or(under),
        links: Some(links.clone()),
    }).collect();
    assert_eq!(layout(&nodes).len(), nodes.len());
    for e in edges(&nodes, true) {
        assert!(e.from < nodes.len() && e.to < nodes.len() && e.from != e.to);
    }
}

/// What makers of licences write.
pub const RTF: &[u8] = b"{\\rtf1\\ansi\\ansicpg1252\\deff0{\\fonttbl{\\f0\\fswiss{\\*\\panose 02}Arial;}}{\\colortbl;\\red0\\green0\\blue255;}\r\n{\\*\\generator Word;}\\pard\\b LICENCE\\b0\\par\r\n{\\pntext\\f1\\'B7\\tab}caf\\'e9 \\u8220?a\\u8221?\\~\\{b\\}{\\v gone}\\line\r\n\\uc2\\u-3913\\'a1\\'a2x{\\pict\\bin3 }}}}\\emdash y}after";

fn rtf(d: &[u8]) {
    let text = crate::rtf::text(d, &|_, b| b.iter().map(|&b| b as u16).collect());
    assert!(text.len() <= d.len());
}
