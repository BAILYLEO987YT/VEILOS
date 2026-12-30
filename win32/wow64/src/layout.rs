//! Structures whose 32-bit and 64-bit forms differ.
//!
//! Every pointer here is below 2 GiB, in both kinds of code, so only the room
//! it takes differs. A layout says what's in a structure, field by field:
//! `d` a DWORD, `w` a WORD, `b` a byte, `q` eight bytes, `p` a pointer, handle
//! or size (4 bytes in 32-bit code, 8 in 64-bit), `P` a pointer to a function
//! that 64-bit code calls (the letter after it says which kind: callback.rs),
//! `s` the structure's own size, and `[n]` n bytes as they are. A number
//! before a letter repeats it. `!` first: the 32-bit form has no gaps.

use crate::callback;

/// Room for any 64-bit form (NOTIFYICONDATAW is the biggest).
pub type Room = [u64; 128];

pub fn layout(name: &str) -> &'static str {
    match name {
        "MSG" => "pdppddd",
        "PS" => "pd4ddd[32]",
        "WCW" => "dPwddppppppp",
        "WCA" => "dPaddppppppp",
        "WCXW" => "sdPwddppppppp",
        "WCXA" => "sdPaddppppppp",
        "ICONINFO" => "dddpp",
        "BITMAP" => "ddddwwp",
        "DIBSECTION" => "ddddwwp[40]3dpd",
        "LOGBRUSH" => "ddp",
        "DOCINFO" => "spppd",
        "SA" => "spd",
        "SD" => "bbwpppp",
        "SI" => "sppp8dwwpppp",
        "PI" => "ppdd",
        "SYSINFO" => "ddpppdddww",
        "MBI" => "ppdpddd",
        "OVERLAPPED" => "ppddp",
        "MII" => "sddddpppppdp",
        "TME" => "sdpd",
        "OFN" => "sppppddpdpdppdwwppPhppdd",
        "MBP" => "sppppdppPtd",
        "BI" => "ppppdP4pd",
        "SFIW" => "pdd[680]",
        "SFIA" => "pdd[340]",
        "SFO" => "!pdppwdpp",
        "SEI" => "sdpppppdppppdpp",
        "PE32W" => "s2dp5d[520]",
        "IOSB" => "pp",
        "OA" => "sppdpp",
        "UNICODE_STRING" => "wwp",
        "SII" => "spdd[520]",
        "NIDW" => "spdddp[256]dd[512]d[128]d[16]p",
        "NIDA" => "spdddp[128]dd[256]d[64]d[16]p",
        "ABD" => "spdd4dp",
        "CREATESTRUCT" => "pppp4ddppd",
        "WINDOWPOS" => "pp5d",
        "DRAWITEM" => "5dpp4dp",
        "MEASUREITEM" => "5dp",
        "DELETEITEM" => "3dpp",
        "COMPAREITEM" => "ddpdpdpd",
        "COPYDATA" => "pdp",
        "HELPINFO" => "sddpp2d",
        "MDICREATE" => "ppp4ddp",
        "NMHDR" => "ppd",
        "NMLISTVIEW" => "ppd5dddp",
        "NMITEMACTIVATE" => "ppd5dddpd",
        "NMLVDISPINFO" => "ppd5dpddpddpppd",
        "NMTREEVIEW" => "ppdddpddpddddpdpddpddddpdd",
        "NMTVDISPINFO" => "ppddpddpddddp",
        "NMCUSTOMDRAW" => "ppddp4dpdp",
        "NMLVCUSTOMDRAW" => "ppddp4dpdpdddddddd4dd",
        "NMTVCUSTOMDRAW" => "ppddp4dpdpddd",
        "NMTTDISPINFO" => "ppdp[160]pdp",
        "NMLINK" => "ppddpp2d",
        "LVITEM" => "dddddpddpdddppd",
        "LVCOLUMN" => "dddpddddddd",
        "LVFINDINFO" => "dpp2dd",
        "TVITEM" => "dpddpddddpddpdd",
        "TVINSERT" => "ppdpddpddddpddpdd",
        "TVHITTEST" => "2ddp",
        "TCITEM" => "dddpddp",
        "HDITEM" => "ddppddpdddpd",
        "TOOLINFO" => "sdpp4dpppp",
        "TBBUTTON" => "ddbbpp",
        "TBADDBITMAP" => "pp",
        "EDITSTREAM" => "4pdP4",
        "TEXTRANGE" => "2dp",
        "IMAGELISTDRAW" => "spdp13d",
        "IMAGEINFO" => "pp2d4d",
        "IEPROXY" => "dppp",
        _ => "",
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Way {
    In,
    Out,
}

/// The sizes of a layout's two forms.
pub fn sizes(l: &str) -> (usize, usize) {
    walk(l, core::ptr::null_mut(), core::ptr::null_mut(), usize::MAX, Way::In)
}

/// Make the 64-bit form of `src`.
pub fn widen(name: &str, src: u32, dst: *mut u8) {
    if name == VARIANT {
        return variant(src as *const u8, dst, true);
    }
    let l = layout(name);
    let (narrow, wide) = sizes(l);
    unsafe {
        core::ptr::write_bytes(dst, 0, wide);
        // A program may know a shorter form than ours.
        let limit = if l.starts_with('s') { (*(src as *const u32) as usize).min(narrow) } else { narrow };
        walk(l, src as *mut u8, dst, limit, Way::In);
    }
}

/// Put what 64-bit code has made of it back in the 32-bit form.
pub fn narrow(name: &str, src: *mut u8, dst: u32) {
    if name == VARIANT {
        return variant(src, dst as *mut u8, false);
    }
    let l = layout(name);
    let limit = if l.starts_with('s') { unsafe { *(dst as *const u32) as usize } } else { usize::MAX };
    walk(l, dst as *mut u8, src, limit, Way::Out);
}

/// PROPVARIANT, of which the kind says what's in it: 16 bytes in 32-bit code
/// and 24 in 64-bit.
const VARIANT: &str = "PV";
fn variant(src: *const u8, dst: *mut u8, wide: bool) {
    unsafe {
        core::ptr::write_bytes(dst, 0, if wide { 24 } else { 16 });
        core::ptr::copy_nonoverlapping(src, dst, 8);
        let (src, dst) = (src.add(8), dst.add(8));
        match *(src.sub(8) as *const u16) {
            // Numbers.
            0..=7 | 10 | 11 | 14 | 16..=23 | 64 => core::ptr::copy_nonoverlapping(src, dst, 8),
            // A size, and where it is: VT_BLOB, VT_CF, counted arrays.
            65 | 71 | 0x1000..=0x1FFF => {
                core::ptr::copy_nonoverlapping(src, dst, 4);
                let (from, to) = if wide { (4, 8) } else { (8, 4) };
                core::ptr::copy_nonoverlapping(src.add(from), dst.add(to), 4);
            }
            // Where it is.
            _ => core::ptr::copy_nonoverlapping(src, dst, 4),
        }
    }
}

fn walk(l: &str, narrow: *mut u8, wide: *mut u8, limit: usize, way: Way) -> (usize, usize) {
    let real = !narrow.is_null();
    let packed = l.starts_with('!');
    let packed4 = l.starts_with('4') && l[1..].starts_with('p');
    let b = l.as_bytes();
    let mut i = (packed || packed4) as usize;
    let (mut n, mut w) = (0usize, 0usize);
    let (mut nal, mut wal) = (1usize, 1usize);
    while i < b.len() {
        let mut times = 0usize;
        while b[i].is_ascii_digit() {
            times = times * 10 + (b[i] - b'0') as usize;
            i += 1;
        }
        let kind = b[i];
        i += 1;
        let mut proc_kind = 0;
        let (ns, ws, na, wa) = match kind {
            b'b' => (1, 1, 1, 1),
            b'w' => (2, 2, 2, 2),
            b'q' => (8, 8, 8, 8),
            b'p' => (4, 8, 4, 8),
            b'P' => {
                proc_kind = b[i];
                i += 1;
                (4, 8, 4, 8)
            }
            b'[' => {
                let mut size = 0usize;
                while b[i] != b']' {
                    size = size * 10 + (b[i] - b'0') as usize;
                    i += 1;
                }
                i += 1;
                (size, size, 1, 1)
            }
            _ => (4, 4, 4, 4),
        };
        let na = if packed { 1 } else { na };
        let wa = if packed4 { wa.min(4) } else { wa };
        nal = nal.max(na);
        wal = wal.max(wa);
        for _ in 0..times.max(1) {
            n = n.next_multiple_of(na);
            w = w.next_multiple_of(wa);
            if real && n + ns <= limit {
                unsafe {
                    let (from, to) = (narrow.add(n), wide.add(w));
                    match (kind, way) {
                        (b's', Way::In) => *(to as *mut u32) = sizes(l).1 as u32,
                        (b's', Way::Out) => {}
                        (b'p', Way::In) => (to as *mut i64).write_unaligned((from as *const i32).read_unaligned() as i64),
                        (b'P', Way::In) => (to as *mut u64).write_unaligned(callback::wrap((from as *const u32).read_unaligned(), proc_kind)),
                        (b'p', Way::Out) => (from as *mut u32).write_unaligned(low((to as *const u64).read_unaligned())),
                        (b'P', Way::Out) => (from as *mut u32).write_unaligned(callback::unwrap((to as *const u64).read_unaligned())),
                        (_, Way::In) => core::ptr::copy_nonoverlapping(from, to, ns),
                        (_, Way::Out) => core::ptr::copy_nonoverlapping(to, from, ns),
                    }
                }
            }
            n += ns;
            w += ws;
        }
    }
    (n.next_multiple_of(nal), w.next_multiple_of(wal))
}

/// A pointer, handle or size as 32-bit code has it; one that doesn't fit (the
/// process's parameters are up high) is none.
pub fn low(v: u64) -> u32 {
    if v < 0x8000_0000 || v as i64 as i32 as i64 == v as i64 { v as u32 } else { 0 }
}
