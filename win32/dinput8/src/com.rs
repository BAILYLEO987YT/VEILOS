//! GUIDs and result codes, and copying strings and structures out.

pub type HResult = i32;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Guid(pub u32, pub u16, pub u16, pub [u8; 8]);

const TAIL: [u8; 8] = [0xBF, 0xC7, 0x44, 0x45, 0x53, 0x54, 0, 0];
const TAIL7: [u8; 8] = [0x8E, 0x9D, 0x00, 0xC0, 0x4F, 0x68, 0x44, 0xAE];

pub const GUID_NULL: Guid = Guid(0, 0, 0, [0; 8]);
pub const IID_IUNKNOWN: Guid = Guid(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
pub const IID_ICLASSFACTORY: Guid = Guid(1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);

pub const CLSID_DIRECTINPUT: Guid = Guid(0x25E6_09E0, 0xB259, 0x11CF, TAIL);
pub const CLSID_DIRECTINPUT8: Guid = Guid(0x25E6_09E4, 0xB259, 0x11CF, TAIL);

/// IDirectInput, 2, 7 and 8: (ANSI, Unicode).
pub const IID_DI: [(Guid, Guid); 4] = [
    (Guid(0x8952_1360, 0xAA8A, 0x11CF, TAIL), Guid(0x8952_1361, 0xAA8A, 0x11CF, TAIL)),
    (Guid(0x5944_E662, 0xAA8A, 0x11CF, TAIL), Guid(0x5944_E663, 0xAA8A, 0x11CF, TAIL)),
    (Guid(0x9A4C_B684, 0x236D, 0x11D3, TAIL7), Guid(0x9A4C_B685, 0x236D, 0x11D3, TAIL7)),
    (
        Guid(0xBF79_8030, 0x483A, 0x4DA2, [0xAA, 0x99, 0x5D, 0x64, 0xED, 0x36, 0x97, 0x00]),
        Guid(0xBF79_8031, 0x483A, 0x4DA2, [0xAA, 0x99, 0x5D, 0x64, 0xED, 0x36, 0x97, 0x00]),
    ),
];

/// IDirectInputDevice, 2, 7 and 8: (ANSI, Unicode).
pub const IID_DEV: [(Guid, Guid); 4] = [
    (Guid(0x5944_E680, 0xC92E, 0x11CF, TAIL), Guid(0x5944_E681, 0xC92E, 0x11CF, TAIL)),
    (Guid(0x5944_E682, 0xC92E, 0x11CF, TAIL), Guid(0x5944_E683, 0xC92E, 0x11CF, TAIL)),
    (Guid(0x57D7_C6BC, 0x2356, 0x11D3, TAIL7), Guid(0x57D7_C6BD, 0x2356, 0x11D3, TAIL7)),
    (
        Guid(0x54D4_1080, 0xDC15, 0x4833, [0xA4, 0x1B, 0x74, 0x8F, 0x73, 0xA3, 0x81, 0x79]),
        Guid(0x54D4_1081, 0xDC15, 0x4833, [0xA4, 0x1B, 0x74, 0x8F, 0x73, 0xA3, 0x81, 0x79]),
    ),
];

pub const GUID_XAXIS: Guid = Guid(0xA36D_02E0, 0xC9F3, 0x11CF, TAIL);
pub const GUID_YAXIS: Guid = Guid(0xA36D_02E1, 0xC9F3, 0x11CF, TAIL);
pub const GUID_ZAXIS: Guid = Guid(0xA36D_02E2, 0xC9F3, 0x11CF, TAIL);
pub const GUID_BUTTON: Guid = Guid(0xA36D_02F0, 0xC9F3, 0x11CF, TAIL);
pub const GUID_KEY: Guid = Guid(0x5572_8220, 0xD33C, 0x11CF, TAIL);
pub const GUID_SYSMOUSE: Guid = Guid(0x6F1D_2B60, 0xD5A0, 0x11CF, TAIL);
pub const GUID_SYSKEYBOARD: Guid = Guid(0x6F1D_2B61, 0xD5A0, 0x11CF, TAIL);
/// The emulated ones DirectInput has beside them (aliases of the same
/// devices, created but not enumerated unless asked for).
pub const GUID_MOUSE_EM: [Guid; 2] = [Guid(0x6F1D_2B80, 0xD5A0, 0x11CF, TAIL), Guid(0x6F1D_2B81, 0xD5A0, 0x11CF, TAIL)];
pub const GUID_KEYBOARD_EM: [Guid; 2] = [Guid(0x6F1D_2B82, 0xD5A0, 0x11CF, TAIL), Guid(0x6F1D_2B83, 0xD5A0, 0x11CF, TAIL)];

const fn hr(v: u32) -> HResult {
    v as i32
}

pub const DI_OK: HResult = 0;
/// S_FALSE: DI_NOEFFECT, DI_PROPNOEFFECT, DI_BUFFEROVERFLOW, DI_NOTATTACHED.
pub const DI_NOEFFECT: HResult = 1;
pub const E_NOINTERFACE: HResult = hr(0x8000_4002);
pub const E_POINTER: HResult = hr(0x8000_4003);
pub const E_HANDLE: HResult = hr(0x8007_0006);
pub const CLASS_E_NOAGGREGATION: HResult = hr(0x8004_0110);
pub const CLASS_E_CLASSNOTAVAILABLE: HResult = hr(0x8004_0111);
/// REGDB_E_CLASSNOTREG.
pub const DIERR_DEVICENOTREG: HResult = hr(0x8004_0154);
pub const DIERR_OLDDIRECTINPUTVERSION: HResult = hr(0x8007_047E);
pub const DIERR_BETADIRECTINPUTVERSION: HResult = hr(0x8007_0481);
pub const DIERR_NOTINITIALIZED: HResult = hr(0x8007_0015);
pub const DIERR_OBJECTNOTFOUND: HResult = hr(0x8007_0002);
pub const DIERR_INVALIDPARAM: HResult = hr(0x8007_0057);
/// E_NOTIMPL.
pub const DIERR_UNSUPPORTED: HResult = hr(0x8000_4001);
/// E_ACCESSDENIED: also DIERR_READONLY and DIERR_HANDLEEXISTS.
pub const DIERR_OTHERAPPHASPRIO: HResult = hr(0x8007_0005);
pub const DIERR_READONLY: HResult = DIERR_OTHERAPPHASPRIO;
pub const DIERR_INPUTLOST: HResult = hr(0x8007_001E);
pub const DIERR_NOTACQUIRED: HResult = hr(0x8007_000C);
pub const DIERR_ACQUIRED: HResult = hr(0x8007_00AA);
pub const DIERR_NOTBUFFERED: HResult = hr(0x8004_0207);

/// `s` into a field of 260 characters at `at`, ANSI or Unicode.
pub unsafe fn put_name(at: *mut u8, s: &str, wide: bool) {
    let n = s.len().min(259);
    for i in 0..260 {
        let c = if i < n { s.as_bytes()[i] } else { 0 };
        unsafe {
            if wide {
                (at as *mut u16).add(i).write_unaligned(c as u16);
            } else {
                *at.add(i) = c;
            }
        }
    }
}

pub unsafe fn put<T>(base: *mut u8, at: usize, v: T) {
    unsafe { (base.add(at) as *mut T).write_unaligned(v) };
}

pub unsafe fn get<T: Copy>(base: *const u8, at: usize) -> T {
    unsafe { (base.add(at) as *const T).read_unaligned() }
}
