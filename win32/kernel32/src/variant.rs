//! oleaut32's conversions between a VARIANT's types: numbers, booleans and
//! text (en-US's way of writing them).

use crate::toolchain::{SysAllocStringLen, SysFreeString, SysStringLen, VariantClear, VariantCopy};

const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;
const DISP_E_TYPEMISMATCH: i32 = 0x8002_0005u32 as i32;
const DISP_E_OVERFLOW: i32 = 0x8002_000Au32 as i32;

const VT_BSTR: u16 = 8;
const VT_BOOL: u16 = 11;
const VT_BYREF: u16 = 0x4000;
const VT_BYREF_VARIANT: u16 = VT_BYREF | 12;

enum Value {
    Int(i128),
    Real(f64),
    Bool(bool),
    Text(alloc::string::String),
}

/// What a VARIANT of `kind` holds at `p`.
unsafe fn read(kind: u16, p: *const u8) -> Option<Value> {
    macro_rules! at {
        ($t:ty) => {
            unsafe { (p as *const $t).read_unaligned() }
        };
    }
    Some(match kind {
        0 => Value::Int(0),
        2 => Value::Int(at!(i16) as i128),
        3 | 22 => Value::Int(at!(i32) as i128),
        16 => Value::Int(at!(i8) as i128),
        17 => Value::Int(at!(u8) as i128),
        18 => Value::Int(at!(u16) as i128),
        10 | 19 | 23 => Value::Int(at!(u32) as i128),
        20 => Value::Int(at!(i64) as i128),
        21 => Value::Int(at!(u64) as i128),
        4 => Value::Real(at!(f32) as f64),
        5 => Value::Real(at!(f64)),
        6 => Value::Real(at!(i64) as f64 / 10_000.0), // currency
        VT_BOOL => Value::Bool(at!(i16) != 0),
        VT_BSTR => {
            let s = at!(*const u16);
            let units = if s.is_null() { &[][..] } else { unsafe { core::slice::from_raw_parts(s, SysStringLen(s) as usize) } };
            Value::Text(alloc::string::String::from_utf16_lossy(units))
        }
        _ => return None,
    })
}

/// To the nearest whole number, halves to the even one.
fn round(v: f64) -> Result<i128, i32> {
    if !v.is_finite() || v.abs() > 2e19 {
        return Err(DISP_E_OVERFLOW);
    }
    let whole = v as i128;
    let part = v - whole as f64;
    let up = part.abs() > 0.5 || part.abs() == 0.5 && whole % 2 != 0;
    Ok(if up { whole + if v < 0.0 { -1 } else { 1 } } else { whole })
}

fn number(s: &str) -> Result<f64, i32> {
    let s = s.trim();
    let hex = s.strip_prefix("&H").or_else(|| s.strip_prefix("&h")).or_else(|| s.strip_prefix("0x"));
    if let Some(hex) = hex {
        return i64::from_str_radix(hex, 16).map(|v| v as f64).map_err(|_| DISP_E_TYPEMISMATCH);
    }
    // (Rust would take "inf" and "nan" too.)
    if !s.bytes().any(|b| b.is_ascii_digit()) {
        return Err(DISP_E_TYPEMISMATCH);
    }
    s.replace(',', "").parse().map_err(|_| DISP_E_TYPEMISMATCH)
}

impl Value {
    fn int(&self) -> Result<i128, i32> {
        match self {
            Value::Int(v) => Ok(*v),
            Value::Real(v) => round(*v),
            Value::Bool(v) => Ok(-(*v as i128)),
            Value::Text(s) => match s.trim().parse::<i64>() {
                Ok(v) => Ok(v as i128),
                Err(_) => round(number(s)?),
            },
        }
    }
    fn real(&self) -> Result<f64, i32> {
        match self {
            Value::Int(v) => Ok(*v as f64),
            Value::Real(v) => Ok(*v),
            Value::Bool(v) => Ok(-(*v as i32) as f64),
            Value::Text(s) => number(s),
        }
    }
    fn boolean(&self) -> Result<bool, i32> {
        match self {
            Value::Bool(v) => Ok(*v),
            Value::Text(s) if s.eq_ignore_ascii_case("true") || s == "#TRUE#" => Ok(true),
            Value::Text(s) if s.eq_ignore_ascii_case("false") || s == "#FALSE#" => Ok(false),
            v => Ok(v.real()? != 0.0),
        }
    }
    /// `words`: a boolean as True and False rather than -1 and 0.
    fn text(&self, words: bool) -> alloc::string::String {
        match self {
            Value::Int(v) => alloc::format!("{v}"),
            Value::Real(v) => alloc::format!("{v}"),
            Value::Bool(v) if words => alloc::string::String::from(if *v { "True" } else { "False" }),
            Value::Bool(v) => alloc::string::String::from(if *v { "-1" } else { "0" }),
            Value::Text(s) => s.clone(),
        }
    }
}

/// `v` as a value of type `kind`, in a VARIANT's 8 bytes.
fn write(kind: u16, v: &Value, words: bool) -> Result<u64, i32> {
    macro_rules! int {
        ($t:ty) => {
            <$t>::try_from(v.int()?).map_err(|_| DISP_E_OVERFLOW)? as u64
        };
    }
    Ok(match kind {
        0 | 1 => 0,
        2 => int!(i16),
        3 | 22 => int!(i32),
        16 => int!(i8),
        17 => int!(u8),
        18 => int!(u16),
        19 | 23 => int!(u32),
        20 => int!(i64),
        21 => int!(u64),
        4 => (v.real()? as f32).to_bits() as u64,
        5 => v.real()?.to_bits(),
        6 => i64::try_from(round(v.real()? * 10_000.0)?).map_err(|_| DISP_E_OVERFLOW)? as u64,
        VT_BOOL => if v.boolean()? { 0xFFFF } else { 0 },
        VT_BSTR => {
            let units: alloc::vec::Vec<u16> = v.text(words).encode_utf16().collect();
            let s = unsafe { SysAllocStringLen(units.as_ptr(), units.len() as u32) };
            if s.is_null() {
                return Err(E_OUTOFMEMORY);
            }
            s as u64
        }
        _ => return Err(DISP_E_TYPEMISMATCH),
    })
}

/// VariantChangeTypeEx(to, from, locale, flags, kind): dates, objects and
/// decimals aren't converted.
#[no_mangle]
pub unsafe extern "system" fn VariantChangeTypeEx(to: *mut u8, from: *const u8, _lcid: u32, flags: u16, kind: u16) -> i32 {
    const VARIANT_ALPHABOOL: u16 = 2;
    if to.is_null() || from.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let (mut from, mut was) = (from, *(from as *const u16));
        if was == VT_BYREF_VARIANT {
            from = *(from.add(8) as *const *const u8);
            was = *(from as *const u16);
        }
        if was == kind {
            return VariantCopy(to, from);
        }
        let at = if was & VT_BYREF != 0 { *(from.add(8) as *const *const u8) } else { from.add(8) };
        let Some(v) = read(was & !VT_BYREF, at) else { return DISP_E_TYPEMISMATCH };
        let new = match write(kind, &v, flags & VARIANT_ALPHABOOL != 0) {
            Ok(new) => new,
            Err(e) => return e,
        };
        let e = VariantClear(to);
        if e != 0 {
            if kind == VT_BSTR {
                SysFreeString(new as *mut u16);
            }
            return e;
        }
        core::ptr::write_bytes(to, 0, 24);
        *(to as *mut u16) = kind;
        *(to.add(8) as *mut u64) = new;
    }
    0
}

#[no_mangle]
pub unsafe extern "system" fn VariantChangeType(to: *mut u8, from: *const u8, flags: u16, kind: u16) -> i32 {
    unsafe { VariantChangeTypeEx(to, from, 0x409, flags, kind) }
}

/// VariantCopy, of what `from` points to if it points to something.
#[no_mangle]
pub unsafe extern "system" fn VariantCopyInd(to: *mut u8, from: *const u8) -> i32 {
    if to.is_null() || from.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let kind = *(from as *const u16);
        if kind & VT_BYREF == 0 {
            return VariantCopy(to, from);
        }
        let at = *(from.add(8) as *const *const u8);
        if kind == VT_BYREF_VARIANT {
            return VariantCopy(to, at);
        }
        let kind = kind & !VT_BYREF;
        let size = match kind {
            16 | 17 => 1,
            2 | VT_BOOL | 18 => 2,
            3 | 4 | 10 | 19 | 22 | 23 => 4,
            14 => {
                // A decimal lies over the whole of it but its type.
                let mut v = [0u64; 3];
                core::ptr::copy_nonoverlapping(at, v.as_mut_ptr() as *mut u8, 16);
                *(v.as_mut_ptr() as *mut u16) = kind;
                return VariantCopy(to, v.as_ptr() as *const u8);
            }
            _ => 8,
        };
        let mut v = [0u64; 3];
        v[0] = kind as u64;
        core::ptr::copy_nonoverlapping(at, v.as_mut_ptr().add(1) as *mut u8, size);
        VariantCopy(to, v.as_ptr() as *const u8)
    }
}

/// Puts a new string in `*s` in place of the one there.
#[no_mangle]
pub unsafe extern "system" fn SysReAllocStringLen(s: *mut *mut u16, text: *const u16, len: u32) -> i32 {
    if s.is_null() {
        return 0;
    }
    unsafe {
        let new = SysAllocStringLen(text, len);
        if new.is_null() {
            return 0;
        }
        let old = *s;
        // With no text, what was there stays, as far as it fits.
        if text.is_null() && !old.is_null() {
            core::ptr::copy_nonoverlapping(old, new, len.min(SysStringLen(old)) as usize);
        }
        *s = new;
        SysFreeString(old);
    }
    1
}
