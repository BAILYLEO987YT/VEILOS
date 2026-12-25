//! IDWriteFontFallback: which font has the characters another lacks.
//!
//! The base family if it has them, else the first of the system's fonts that
//! does, in the collection's order (text faces, then C:\FONTS\FALLBACK's);
//! for an emoji, one with colour glyphs first.

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::collection::{CollectionObj, FontObj, FontRef, COLLECTION, FONT};
use crate::com::*;
use crate::font::{emoji_by_default, invisible};
use crate::library::{system, Collection};
use crate::wide_str;

static FALLBACK_VTBL: Vtbl<4> = vtbl![map_characters];
pub static FALLBACK: Kind = Kind::of::<(), 4>(&[Guid(0xefa008f9, 0xf7a1, 0x48bf, [0xb0, 0x5c, 0xf2, 0x24, 0x71, 0x3c, 0xc0, 0xff])], &FALLBACK_VTBL);

/// The text from `position`, up to `length` units, as the source gives it.
unsafe fn text_of(source: *mut (), position: u32, length: u32) -> Result<Vec<u16>, HResult> {
    let mut text = Vec::new();
    while (text.len() as u32) < length {
        let (mut at, mut n): (*const u16, u32) = (core::ptr::null(), 0);
        let hr = unsafe { method::<unsafe extern "system" fn(*mut (), u32, *mut *const u16, *mut u32) -> HResult>(source, 3)(source, position + text.len() as u32, &mut at, &mut n) };
        if hr < 0 {
            return Err(hr);
        }
        if at.is_null() || n == 0 {
            break;
        }
        text.extend_from_slice(unsafe { core::slice::from_raw_parts(at, n.min(length - text.len() as u32) as usize) });
    }
    Ok(text)
}

/// Joins the character before it: drawn with that one's font if it can be.
fn joins(c: char) -> bool {
    invisible(c) || matches!(c as u32, 0x300..=0x36F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0x3099 | 0x309A | 0xFE20..=0xFE2F | 0x1F3FB..=0x1F3FF)
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn map_characters(
    _this: *mut (), source: *mut (), position: u32, length: u32, base: *mut CollectionObj, base_family: *const u16, weight: u32, style: u32, stretch: u32,
    mapped: *mut u32, out: *mut *mut FontObj, scale: *mut f32,
) -> HResult {
    if source.is_null() || mapped.is_null() || out.is_null() || scale.is_null() {
        return E_POINTER;
    }
    unsafe { (*mapped, *out, *scale) = (0, core::ptr::null_mut(), 1.0) };
    if length == 0 {
        return S_OK;
    }
    let text = match unsafe { text_of(source, position, length) } {
        Ok(t) if !t.is_empty() => t,
        Ok(_) => return E_INVALIDARG,
        Err(e) => return e,
    };
    let fonts = system();
    // The base family is one of ours, or it's looked for among the system's.
    let own: Arc<Collection> = if unsafe { is(base as *const (), &COLLECTION) } { unsafe { (*base).body.clone() } } else { fonts.clone() };
    let base_face = (!base_family.is_null()).then(|| own.find(&unsafe { wide_str(base_family) })).flatten().map(|f| own.ranked(f, weight, stretch, style)[0]);
    let chars: Vec<char> = char::decode_utf16(text.iter().copied()).map(|c| c.unwrap_or('\u{FFFD}')).collect();
    let pick = |c: char, emoji: bool| -> Option<(bool, usize)> {
        let c = c as u32;
        let colour = || fonts.faces.iter().position(|f| f.font.is_colour() && f.has(c)).map(|i| (false, i));
        emoji.then(colour)
            .flatten()
            .or_else(|| base_face.filter(|&f| own.faces[f].has(c)).map(|f| (true, f)))
            .or_else(|| {
                // The best of the first family with it.
                (0..fonts.families.len()).find_map(|m| fonts.ranked(m, weight, stretch, style).into_iter().find(|&i| fonts.faces[i].has(c))).map(|i| (false, i))
            })
    };
    // VS16 asks for the emoji form, VS15 for the text one.
    let font_at = |i: usize| {
        let next = chars.get(i + 1).copied();
        pick(chars[i], next == Some('\u{FE0F}') || next != Some('\u{FE0E}') && emoji_by_default(chars[i]))
    };
    let first = font_at(0);
    let mut n = chars[0].len_utf16();
    for i in 1..chars.len() {
        if !joins(chars[i]) && font_at(i) != first {
            break;
        }
        n += chars[i].len_utf16();
    }
    unsafe {
        *mapped = n as u32;
        match first {
            Some((of_base, face)) => give(out, &FONT, FontRef { collection: if of_base { own } else { fonts.clone() }, face }),
            None => S_OK,
        }
    }
}
