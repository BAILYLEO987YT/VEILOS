//! Task dialogs: `TaskDialog` and `TaskDialogIndirect`.
//!
//! A task dialog is a dialog built from a TASKDIALOGCONFIG: a main
//! instruction, content, the program's own buttons (or command links) and
//! the common ones (OK, Yes, No, Retry, Cancel, Close), radio buttons, a
//! verification check box, expandable details, a footer and a progress bar.
//! Any of its strings may be a resource ID (MAKEINTRESOURCE) to load from
//! the config's module. The program's callback gets the TDN_*
//! notifications, and it can drive the dialog with the TDM_* messages,
//! including moving to another page (TDM_NAVIGATE_PAGE).
//!
//! It is laid out here as an in-memory dialog template and run with
//! `DialogBoxIndirectParamW`.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::dllrt::Lock;
use crate::{Bool, Hwnd};

const S_OK: i32 = 0;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const E_FAIL: i32 = 0x8000_4005u32 as i32;

// TASKDIALOG_FLAGS.
const TDF_ENABLE_HYPERLINKS: u32 = 0x1;
const TDF_USE_HICON_MAIN: u32 = 0x2;
const TDF_ALLOW_DIALOG_CANCELLATION: u32 = 0x8;
const TDF_USE_COMMAND_LINKS: u32 = 0x10;
const TDF_USE_COMMAND_LINKS_NO_ICON: u32 = 0x20;
const TDF_EXPAND_FOOTER_AREA: u32 = 0x40;
const TDF_EXPANDED_BY_DEFAULT: u32 = 0x80;
const TDF_VERIFICATION_FLAG_CHECKED: u32 = 0x100;
const TDF_SHOW_PROGRESS_BAR: u32 = 0x200;
const TDF_SHOW_MARQUEE_PROGRESS_BAR: u32 = 0x400;
const TDF_CALLBACK_TIMER: u32 = 0x800;
const TDF_NO_DEFAULT_RADIO_BUTTON: u32 = 0x4000;
const TDF_CAN_BE_MINIMIZED: u32 = 0x8000;

// Notifications to the callback.
const TDN_CREATED: u32 = 0;
const TDN_NAVIGATED: u32 = 1;
const TDN_BUTTON_CLICKED: u32 = 2;
const TDN_TIMER: u32 = 4;
const TDN_DESTROYED: u32 = 5;
const TDN_RADIO_BUTTON_CLICKED: u32 = 6;
const TDN_DIALOG_CONSTRUCTED: u32 = 7;
const TDN_VERIFICATION_CLICKED: u32 = 8;
const TDN_HELP: u32 = 9;
const TDN_EXPANDO_BUTTON_CLICKED: u32 = 10;

// Messages the program sends the dialog (WM_USER + 101 ...).
const TDM_NAVIGATE_PAGE: u32 = 0x0465;
const TDM_CLICK_BUTTON: u32 = 0x0466;
const TDM_SET_MARQUEE_PROGRESS_BAR: u32 = 0x0467;
const TDM_SET_PROGRESS_BAR_STATE: u32 = 0x0468;
const TDM_SET_PROGRESS_BAR_RANGE: u32 = 0x0469;
const TDM_SET_PROGRESS_BAR_POS: u32 = 0x046A;
const TDM_SET_PROGRESS_BAR_MARQUEE: u32 = 0x046B;
const TDM_SET_ELEMENT_TEXT: u32 = 0x046C;
const TDM_CLICK_RADIO_BUTTON: u32 = 0x046E;
const TDM_ENABLE_BUTTON: u32 = 0x046F;
const TDM_ENABLE_RADIO_BUTTON: u32 = 0x0470;
const TDM_CLICK_VERIFICATION: u32 = 0x0471;
const TDM_UPDATE_ELEMENT_TEXT: u32 = 0x0472;
const TDM_UPDATE_ICON: u32 = 0x0474;

// TASKDIALOG_ELEMENTS.
const TDE_CONTENT: u64 = 0;
const TDE_EXPANDED_INFORMATION: u64 = 1;
const TDE_FOOTER: u64 = 2;
const TDE_MAIN_INSTRUCTION: u64 = 3;

const WM_DESTROY: u32 = 0x0002;
const WM_SETFONT: u32 = 0x0030;
const WM_GETFONT: u32 = 0x0031;
const WM_HELP: u32 = 0x0053;
const WM_INITDIALOG: u32 = 0x0110;
const WM_COMMAND: u32 = 0x0111;
const WM_TIMER: u32 = 0x0113;
const WM_CTLCOLORSTATIC: u32 = 0x0138;
const BM_GETCHECK: u32 = 0x00F0;
const BM_SETCHECK: u32 = 0x00F1;
const STM_SETICON: u32 = 0x0170;
const PBM_SETRANGE: u32 = 0x0401;
const PBM_SETPOS: u32 = 0x0402;
const PBM_SETMARQUEE: u32 = 0x040A;
const PBM_SETSTATE: u32 = 0x0410;
const PBS_MARQUEE: u32 = 0x08;

const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_GROUP: u32 = 0x0002_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_SYSMENU: u32 = 0x0008_0000;
const WS_MINIMIZEBOX: u32 = 0x0002_0000;
const DS_SETFONT: u32 = 0x40;
const DS_MODALFRAME: u32 = 0x80;
const DS_CENTER: u32 = 0x800;
const BS_DEFPUSHBUTTON: u32 = 0x1;
const BS_AUTOCHECKBOX: u32 = 0x3;
const BS_AUTORADIOBUTTON: u32 = 0x9;
const SS_ICON: u32 = 0x3;
const SS_NOPREFIX: u32 = 0x80;
const GWL_STYLE: i32 = -16;
const DWLP_MSGRESULT: i32 = 0;

const IDCANCEL: i32 = 2;

// The dialog's own controls, out of the way of the program's button IDs.
const ID_MAIN: i32 = 0xFF00;
const ID_CONTENT: i32 = 0xFF01;
const ID_EXPANDED: i32 = 0xFF02;
const ID_FOOTER: i32 = 0xFF03;
const ID_ICON: i32 = 0xFF04;
const ID_VERIFY: i32 = 0xFF05;
const ID_EXPANDO: i32 = 0xFF06;
const ID_PROGRESS: i32 = 0xFF07;

const TIMER_ID: u64 = 0x7D;

// Layout, in dialog units.
const MARGIN: i32 = 10;
const GAP: i32 = 7;
const BUTTON_H: i32 = 14;
const BUTTON_MIN_W: i32 = 50;
const CHECK_H: i32 = 10;
const ICON_COLUMN: i32 = 28;
const DEFAULT_TEXT_W: i32 = 230;

/// The common buttons in the order they appear: (TDCBF_ flag, ID, label).
const COMMON: [(u32, i32, &str); 6] = [
    (0x01, 1, "OK"),
    (0x02, 6, "&Yes"),
    (0x04, 7, "&No"),
    (0x10, 4, "&Retry"),
    (0x08, 2, "Cancel"),
    (0x20, 8, "&Close"),
];

/// One page of a task dialog, with its strings already loaded: the
/// program's config may not outlive the call that hands it over.
struct Page {
    parent: Hwnd,
    inst: u64,
    flags: u32,
    common: u32,
    title: Vec<u16>,
    main: Vec<u16>,
    content: Vec<u16>,
    main_icon: u64,
    buttons: Vec<(i32, Vec<u16>)>,
    default_button: i32,
    radios: Vec<(i32, Vec<u16>)>,
    default_radio: i32,
    verify: Vec<u16>,
    expanded: Vec<u16>,
    expand_label: Vec<u16>,
    collapse_label: Vec<u16>,
    footer: Vec<u16>,
    callback: usize,
    refdata: i64,
    width: u32,
}

/// A running task dialog.
struct Td {
    page: Page,
    /// Every push button's ID: the program's, then the common ones.
    push: Vec<i32>,
    default_id: i32,
    /// Escape and the close box end it with IDCANCEL.
    cancel_ok: bool,
    expanded: bool,
    big_font: u64,
    icon: u64,
    started: u32,
    navigated: bool,
    /// A page TDM_NAVIGATE_PAGE asked for: the dialog ends and this one opens.
    next: Option<Page>,
    radio: i32,
    verified: bool,
}

/// The running task dialogs, by window: their state lives in
/// `TaskDialogIndirect`'s frame.
static DIALOGS: Lock<BTreeMap<Hwnd, usize>> = Lock::new(BTreeMap::new());

type Callback = unsafe extern "system" fn(Hwnd, u32, u64, i64, i64) -> i32;

fn s(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// A string argument: absent, a string ID in `inst`, or a string.
fn text(inst: u64, p: u64) -> Vec<u16> {
    if p == 0 {
        return Vec::new();
    }
    if p >> 16 == 0 {
        let mut buf = alloc::vec![0u16; 1024];
        let n = unsafe { crate::LoadStringW(inst, p as u32, buf.as_mut_ptr(), buf.len() as i32) };
        buf.truncate(n.max(0) as usize);
        return buf;
    }
    crate::wstr(p as *const u16)
}

/// The text of hyperlinked content without its `<a ...>` and `</a>` tags.
fn strip_links(t: &[u16]) -> Vec<u16> {
    let lower = |c: u16| if (b'A' as u16..=b'Z' as u16).contains(&c) { c + 32 } else { c };
    let mut out = Vec::with_capacity(t.len());
    let mut i = 0;
    while i < t.len() {
        let rest = &t[i..];
        let opens = rest.len() >= 3 && rest[0] == b'<' as u16 && lower(rest[1]) == b'a' as u16 && matches!(rest[2], 0x20 | 0x09 | 0x3E);
        let closes = rest.len() >= 4 && rest[0] == b'<' as u16 && rest[1] == b'/' as u16 && lower(rest[2]) == b'a' as u16 && rest[3] == b'>' as u16;
        if opens || closes {
            match rest.iter().position(|&c| c == b'>' as u16) {
                Some(end) => i += end + 1,
                None => {
                    out.extend_from_slice(rest);
                    break;
                }
            }
        } else {
            out.push(t[i]);
            i += 1;
        }
    }
    out
}

/// The first line of a label: a command link's note follows a line break.
fn first_line(t: &[u16]) -> Vec<u16> {
    t.iter().copied().take_while(|&c| c != 10 && c != 13).collect()
}

/// The executable's file name: the title when the config gives none.
fn exe_name() -> Vec<u16> {
    let mut buf = alloc::vec![0u16; 260];
    let n = unsafe { crate::GetModuleFileNameW(0, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    buf.truncate(n.min(buf.len()));
    match buf.iter().rposition(|&c| c == b'\\' as u16 || c == b'/' as u16) {
        Some(i) => buf[i + 1..].to_vec(),
        None => buf,
    }
}

/// Read a TASKDIALOGCONFIG (packed, 160 bytes on x64) into a page.
fn parse(config: *const u8) -> Option<Page> {
    if config.is_null() {
        return None;
    }
    let q = |off: usize| unsafe { core::ptr::read_unaligned(config.add(off) as *const u64) };
    let d = |off: usize| unsafe { core::ptr::read_unaligned(config.add(off) as *const u32) };
    if d(0) != 160 {
        return None;
    }
    let inst = q(12);
    let flags = d(20);
    // TASKDIALOG_BUTTON arrays are packed too: an int ID, then the text.
    let list = |count: u32, at: u64| -> Vec<(i32, Vec<u16>)> {
        if at == 0 {
            return Vec::new();
        }
        (0..count as usize)
            .map(|i| {
                let e = (at as usize + i * 12) as *const u8;
                let id = unsafe { core::ptr::read_unaligned(e as *const i32) };
                let label = unsafe { core::ptr::read_unaligned(e.add(4) as *const u64) };
                (id, text(inst, label))
            })
            .collect()
    };
    let links = |t: Vec<u16>| if flags & TDF_ENABLE_HYPERLINKS != 0 { strip_links(&t) } else { t };
    let mut title = text(inst, q(28));
    if title.is_empty() {
        title = exe_name();
    }
    let mut expand_label = text(inst, q(108));
    let mut collapse_label = text(inst, q(116));
    if expand_label.is_empty() {
        expand_label = s("See details");
    }
    if collapse_label.is_empty() {
        collapse_label = s("Hide details");
    }
    Some(Page {
        parent: q(4),
        inst,
        flags,
        common: d(24),
        title,
        main_icon: q(36),
        main: text(inst, q(44)),
        content: links(text(inst, q(52))),
        buttons: list(d(60), q(64)),
        default_button: d(72) as i32,
        radios: list(d(76), q(80)),
        default_radio: d(88) as i32,
        verify: text(inst, q(92)),
        expanded: links(text(inst, q(100))),
        expand_label,
        collapse_label,
        footer: links(text(inst, q(132))),
        callback: q(140) as usize,
        refdata: q(148) as i64,
        width: d(156),
    })
}

/// The main icon: an HICON (TDF_USE_HICON_MAIN), a TD_*_ICON, or an icon
/// resource in the page's module.
fn icon(page: &Page, v: u64) -> u64 {
    if page.flags & TDF_USE_HICON_MAIN != 0 || v == 0 {
        return v;
    }
    let system = |id: u16| unsafe { crate::LoadImageW(0, id as usize as *const u16, 1, 32, 32, 0x8000) };
    if v >> 16 != 0 {
        return 0;
    }
    match v as u16 {
        0xFFFF => system(32515),          // TD_WARNING_ICON
        0xFFFE => system(32513),          // TD_ERROR_ICON
        0xFFFD => system(32516),          // TD_INFORMATION_ICON
        0xFFF7..=0xFFFC => system(32518), // TD_SHIELD_ICON and its banners
        id => match unsafe { crate::LoadImageW(page.inst, id as usize as *const u16, 1, 32, 32, 0) } {
            0 => system(id),
            h => h,
        },
    }
}

/// Measure `t` in `font`, wrapped at `limit` pixels when it is wider:
/// (width, height) in pixels. `prefix` handles `&` as a mnemonic.
fn measure(font: u64, t: &[u16], limit: i32, prefix: bool) -> (i32, i32) {
    if t.is_empty() {
        return (0, 0);
    }
    let hdc = unsafe { crate::CreateCompatibleDC(0) };
    let old = unsafe { crate::SelectObject(hdc, font) };
    let mut buf = t.to_vec();
    let base = 0x400 | 0x40 | if prefix { 0 } else { 0x800 }; // DT_CALCRECT | DT_EXPANDTABS | DT_NOPREFIX
    let mut r = [0, 0, 0, 0];
    unsafe { crate::DrawTextW(hdc, buf.as_mut_ptr(), buf.len() as i32, &mut r, base) };
    if r[2] > limit {
        r = [0, 0, limit, 0];
        unsafe { crate::DrawTextW(hdc, buf.as_mut_ptr(), buf.len() as i32, &mut r, base | 0x10) }; // DT_WORDBREAK
    }
    unsafe {
        crate::SelectObject(hdc, old);
        crate::DeleteDC(hdc);
    }
    (r[2] - r[0], r[3] - r[1])
}

/// A font's dialog base units: average character width, and height.
fn base_units(font: u64) -> (i32, i32) {
    let hdc = unsafe { crate::CreateCompatibleDC(0) };
    let old = unsafe { crate::SelectObject(hdc, font) };
    let abc = s("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz");
    let mut sz = [0i32; 2];
    let mut tm = [0u8; 60];
    unsafe {
        crate::GetTextExtentPoint32W(hdc, abc.as_ptr(), 52, &mut sz);
        crate::GetTextMetricsW(hdc, tm.as_mut_ptr());
        crate::SelectObject(hdc, old);
        crate::DeleteDC(hdc);
    }
    let h = i32::from_le_bytes(tm[0..4].try_into().unwrap());
    (((sz[0] / 26 + 1) / 2).max(1), if h > 0 { h } else { 16 })
}

fn font(height: i32) -> u64 {
    let face = s("MS Shell Dlg\0");
    unsafe { crate::CreateFontW(height, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, face.as_ptr()) }
}

/// A dialog template control: its class is a predefined ordinal or a name.
enum Class<'a> {
    Ordinal(u16),
    Name(&'a str),
}

struct Item<'a> {
    style: u32,
    rect: [i32; 4],
    id: i32,
    class: Class<'a>,
    title: Vec<u16>,
}

/// Lay out the dialog for `td`'s page, fully expanded (WM_INITDIALOG
/// collapses the details when they start hidden): its DLGTEMPLATE.
fn template(td: &Td) -> Vec<u8> {
    let page = &td.page;
    let small = font(-11);
    let base = base_units(small);
    let dx = |px: i32| (px * 4 + base.0 - 1) / base.0;
    let dy = |px: i32| (px * 8 + base.1 - 1) / base.1;
    let px = |du: i32| du * base.0 / 4;
    let has_icon = td.icon != 0;
    let icon_col = if has_icon { ICON_COLUMN } else { 0 };
    let text_limit = if page.width > 0 { (page.width as i32 - 2 * MARGIN - icon_col).max(60) } else { DEFAULT_TEXT_W };
    let limit = px(text_limit);
    let links = page.flags & TDF_USE_COMMAND_LINKS != 0 || page.flags & TDF_USE_COMMAND_LINKS_NO_ICON != 0;

    // Sizes, in dialog units.
    let m = |t: &[u16], f: u64| {
        let (w, h) = measure(f, t, limit, false);
        (dx(w), dy(h))
    };
    let main = m(&page.main, td.big_font);
    let content = m(&page.content, small);
    let expanded = m(&page.expanded, small);
    let footer = m(&page.footer, small);
    let label_w = |t: &[u16]| dx(measure(small, t, i32::MAX, true).0);
    let radios_w = page.radios.iter().map(|r| label_w(&r.1) + 14).max().unwrap_or(0);
    let verify_w = if page.verify.is_empty() { 0 } else { label_w(&page.verify) + 14 };
    let link_w = if links { page.buttons.iter().map(|b| label_w(&first_line(&b.1)) + 16).max().unwrap_or(0) } else { 0 };
    let progress = page.flags & (TDF_SHOW_PROGRESS_BAR | TDF_SHOW_MARQUEE_PROGRESS_BAR) != 0;

    // The bottom row: the details button on the left, the push buttons on
    // the right.
    let mut row: Vec<(i32, Vec<u16>, i32)> = Vec::new();
    if !links {
        for (id, label) in &page.buttons {
            row.push((*id, label.clone(), (label_w(label) + 12).max(BUTTON_MIN_W)));
        }
    }
    for (flag, id, label) in COMMON {
        if page.common & flag != 0 {
            row.push((id, s(label), BUTTON_MIN_W));
        }
    }
    if row.is_empty() && (!links || page.buttons.is_empty()) {
        row.push((1, s("OK"), BUTTON_MIN_W));
    }
    let expando_w = if page.expanded.is_empty() {
        0
    } else {
        (label_w(&page.expand_label).max(label_w(&page.collapse_label)) + 12).max(BUTTON_MIN_W)
    };
    let row_w = row.iter().map(|b| b.2 + 4).sum::<i32>() - 4 + if expando_w > 0 { expando_w + 10 } else { 0 };

    let col_w = [main.0, content.0, expanded.0, radios_w, link_w, if progress { 120 } else { 0 }].into_iter().max().unwrap_or(0).max(60);
    let x0 = MARGIN + icon_col;
    let width = (x0 + col_w + MARGIN).max(row_w + 2 * MARGIN).max(verify_w + 2 * MARGIN).max(footer.0 + 2 * MARGIN);
    let col_w = width - x0 - MARGIN;

    // Place everything, top to bottom.
    let mut items: Vec<Item> = Vec::new();
    let mut y = MARGIN;
    if has_icon {
        items.push(Item { style: SS_ICON, rect: [MARGIN, MARGIN, 21, 20], id: ID_ICON, class: Class::Ordinal(0x82), title: Vec::new() });
    }
    let text_item = |items: &mut Vec<Item>, y: &mut i32, x: i32, w: i32, size: (i32, i32), id: i32, t: &[u16]| {
        if !t.is_empty() {
            items.push(Item { style: SS_NOPREFIX, rect: [x, *y, w, size.1.max(8)], id, class: Class::Ordinal(0x82), title: t.to_vec() });
            *y += size.1.max(8) + GAP;
        }
    };
    text_item(&mut items, &mut y, x0, col_w, main, ID_MAIN, &page.main);
    text_item(&mut items, &mut y, x0, col_w, content, ID_CONTENT, &page.content);
    if page.flags & TDF_EXPAND_FOOTER_AREA == 0 {
        text_item(&mut items, &mut y, x0, col_w, expanded, ID_EXPANDED, &page.expanded);
    }
    if progress {
        let style = if page.flags & TDF_SHOW_MARQUEE_PROGRESS_BAR != 0 { PBS_MARQUEE } else { 0 };
        items.push(Item { style, rect: [x0, y, col_w, 8], id: ID_PROGRESS, class: Class::Name("msctls_progress32"), title: Vec::new() });
        y += 8 + GAP;
    }
    if has_icon {
        y = y.max(MARGIN + 20 + GAP);
    }
    let mut first_push = true;
    let push_style = |id: i32, first: &mut bool| {
        let mut st = WS_TABSTOP;
        if id == td.default_id {
            st |= BS_DEFPUSHBUTTON;
        }
        if core::mem::take(first) {
            st |= WS_GROUP;
        }
        st
    };
    if links {
        for (id, label) in &page.buttons {
            let st = push_style(*id, &mut first_push);
            items.push(Item { style: st, rect: [x0, y, col_w, BUTTON_H + 4], id: *id, class: Class::Ordinal(0x80), title: first_line(label) });
            y += BUTTON_H + 4 + 3;
        }
        if !page.buttons.is_empty() {
            y += GAP - 3;
        }
    }
    for (i, (id, label)) in page.radios.iter().enumerate() {
        let st = BS_AUTORADIOBUTTON | if i == 0 { WS_GROUP | WS_TABSTOP } else { 0 };
        items.push(Item { style: st, rect: [x0, y, col_w, CHECK_H], id: *id, class: Class::Ordinal(0x80), title: label.clone() });
        y += CHECK_H + 2;
    }
    if !page.radios.is_empty() {
        y += GAP - 2;
    }
    if !page.verify.is_empty() {
        items.push(Item {
            style: BS_AUTOCHECKBOX | WS_TABSTOP | WS_GROUP,
            rect: [MARGIN, y, width - 2 * MARGIN, CHECK_H],
            id: ID_VERIFY,
            class: Class::Ordinal(0x80),
            title: page.verify.clone(),
        });
        y += CHECK_H + GAP;
    }
    if expando_w > 0 {
        let label = if td.expanded { page.collapse_label.clone() } else { page.expand_label.clone() };
        items.push(Item { style: WS_TABSTOP | WS_GROUP, rect: [MARGIN, y, expando_w, BUTTON_H], id: ID_EXPANDO, class: Class::Ordinal(0x80), title: label });
    }
    let mut x = width - MARGIN - (row.iter().map(|b| b.2 + 4).sum::<i32>() - 4);
    for (id, label, w) in &row {
        let st = push_style(*id, &mut first_push);
        items.push(Item { style: st, rect: [x, y, *w, BUTTON_H], id: *id, class: Class::Ordinal(0x80), title: label.clone() });
        x += w + 4;
    }
    y += BUTTON_H + GAP;
    text_item(&mut items, &mut y, MARGIN, width - 2 * MARGIN, footer, ID_FOOTER, &page.footer);
    if page.flags & TDF_EXPAND_FOOTER_AREA != 0 {
        text_item(&mut items, &mut y, MARGIN, width - 2 * MARGIN, expanded, ID_EXPANDED, &page.expanded);
    }
    let height = y - GAP + MARGIN;
    unsafe { crate::DeleteObject(small) };

    // DLGTEMPLATE, then its items.
    let mut d: Vec<u8> = Vec::new();
    let w16 = |d: &mut Vec<u8>, v: u16| d.extend_from_slice(&v.to_le_bytes());
    let w32 = |d: &mut Vec<u8>, v: u32| d.extend_from_slice(&v.to_le_bytes());
    let wstr = |d: &mut Vec<u8>, t: &[u16]| {
        for c in t {
            d.extend_from_slice(&c.to_le_bytes());
        }
        d.extend_from_slice(&[0, 0]);
    };
    let mut style = 0x80C0_0000 | DS_MODALFRAME | DS_CENTER | DS_SETFONT; // WS_POPUP | WS_CAPTION
    if td.cancel_ok {
        style |= WS_SYSMENU;
    }
    if page.flags & TDF_CAN_BE_MINIMIZED != 0 {
        style |= WS_SYSMENU | WS_MINIMIZEBOX;
    }
    w32(&mut d, style);
    w32(&mut d, 0x0001_0000); // WS_EX_CONTROLPARENT
    w16(&mut d, items.len() as u16);
    for v in [0, 0, width, height] {
        w16(&mut d, v as i16 as u16);
    }
    w16(&mut d, 0); // no menu
    w16(&mut d, 0); // the dialog class
    wstr(&mut d, &page.title);
    w16(&mut d, 8);
    wstr(&mut d, &s("MS Shell Dlg"));
    for it in &items {
        while d.len() % 4 != 0 {
            d.push(0);
        }
        w32(&mut d, it.style | WS_CHILD | WS_VISIBLE);
        w32(&mut d, 0);
        for v in it.rect {
            w16(&mut d, v as i16 as u16);
        }
        w16(&mut d, it.id as u16);
        match it.class {
            Class::Ordinal(o) => {
                w16(&mut d, 0xFFFF);
                w16(&mut d, o);
            }
            Class::Name(n) => wstr(&mut d, &s(n)),
        }
        wstr(&mut d, &it.title);
        w16(&mut d, 0); // no creation data
    }
    d
}

/// Tell the program's callback; S_OK when it has none.
fn notify(hwnd: Hwnd, td: &Td, code: u32, wp: u64, lp: i64) -> i32 {
    if td.page.callback == 0 {
        return S_OK;
    }
    let cb: Callback = unsafe { core::mem::transmute(td.page.callback) };
    unsafe { cb(hwnd, code, wp, lp, td.page.refdata) }
}

fn item(hwnd: Hwnd, id: i32) -> Hwnd {
    unsafe { crate::GetDlgItem(hwnd, id) }
}

fn send(hwnd: Hwnd, msg: u32, wp: u64, lp: i64) -> i64 {
    unsafe { crate::SendMessageW(hwnd, msg, wp, lp) }
}

/// A child's rectangle in its dialog's client coordinates.
fn child_rect(dlg: Hwnd, child: Hwnd) -> [i32; 4] {
    let mut r = [0i32; 4];
    unsafe {
        crate::GetWindowRect(child, &mut r);
        crate::MapWindowPoints(0, dlg, r.as_mut_ptr() as *mut [i32; 2], 2);
    }
    r
}

/// Move every control that starts at or below `from` by `delta` pixels
/// (all but `except`), and grow the dialog by as much.
fn shift(dlg: Hwnd, from: i32, delta: i32, except: Hwnd) {
    if delta == 0 {
        return;
    }
    let mut c = unsafe { crate::GetWindow(dlg, 5) }; // GW_CHILD
    while c != 0 {
        if c != except {
            let r = child_rect(dlg, c);
            if r[1] >= from {
                unsafe { crate::SetWindowPos(c, 0, r[0], r[1] + delta, 0, 0, 0x1 | 0x4 | 0x10) }; // NOSIZE | NOZORDER | NOACTIVATE
            }
        }
        c = unsafe { crate::GetWindow(c, 2) }; // GW_HWNDNEXT
    }
    let mut w = [0i32; 4];
    unsafe {
        crate::GetWindowRect(dlg, &mut w);
        crate::SetWindowPos(dlg, 0, 0, 0, w[2] - w[0], w[3] - w[1] + delta, 0x2 | 0x4 | 0x10); // NOMOVE
        crate::InvalidateRect(dlg, core::ptr::null(), 1);
    }
}

/// The space between two stacked controls, in pixels.
fn gap_px(dlg: Hwnd) -> i32 {
    let mut r = [0, 0, 0, GAP];
    unsafe { crate::MapDialogRect(dlg, &mut r) };
    r[3]
}

/// Show or hide the expanded information, moving what is below it.
fn set_expanded(dlg: Hwnd, td: &mut Td, on: bool) {
    let ctl = item(dlg, ID_EXPANDED);
    if ctl == 0 || td.expanded == on {
        return;
    }
    let r = child_rect(dlg, ctl);
    let span = r[3] - r[1] + gap_px(dlg);
    unsafe { crate::ShowWindow(ctl, if on { 5 } else { 0 }) };
    if on {
        shift(dlg, r[1], span, ctl);
    } else {
        shift(dlg, r[3], -span, ctl);
    }
    td.expanded = on;
    let mut label = if on { td.page.collapse_label.clone() } else { td.page.expand_label.clone() };
    label.push(0);
    unsafe { crate::SetWindowTextW(item(dlg, ID_EXPANDO), label.as_ptr()) };
}

/// Set an element's text; with `resize`, refit its height and move what is
/// below it (TDM_SET_ELEMENT_TEXT), else keep its size (TDM_UPDATE_ELEMENT_TEXT).
fn element_text(dlg: Hwnd, td: &Td, element: u64, value: i64, resize: bool) -> i64 {
    let id = match element {
        TDE_CONTENT => ID_CONTENT,
        TDE_EXPANDED_INFORMATION => ID_EXPANDED,
        TDE_FOOTER => ID_FOOTER,
        TDE_MAIN_INSTRUCTION => ID_MAIN,
        _ => return 0,
    };
    let ctl = item(dlg, id);
    if ctl == 0 {
        return 0;
    }
    let mut t = text(td.page.inst, value as u64);
    if td.page.flags & TDF_ENABLE_HYPERLINKS != 0 && id != ID_MAIN {
        t = strip_links(&t);
    }
    if resize {
        let r = child_rect(dlg, ctl);
        let f = send(ctl, WM_GETFONT, 0, 0) as u64;
        let (_, h) = measure(f, &t, r[2] - r[0], false);
        let h = h.max(1);
        let old = r[3] - r[1];
        if h != old {
            unsafe { crate::SetWindowPos(ctl, 0, 0, 0, r[2] - r[0], h, 0x2 | 0x4 | 0x10) };
            if unsafe { crate::IsWindowVisible(ctl) } != 0 {
                shift(dlg, r[3], h - old, ctl);
            }
        }
    }
    t.push(0);
    unsafe { crate::SetWindowTextW(ctl, t.as_ptr()) };
    1
}

fn init(dlg: Hwnd, td: &mut Td) {
    let main = item(dlg, ID_MAIN);
    if main != 0 && td.big_font != 0 {
        send(main, WM_SETFONT, td.big_font, 1);
    }
    if td.icon != 0 {
        send(item(dlg, ID_ICON), STM_SETICON, td.icon, 0);
    }
    if !td.page.radios.is_empty() && td.page.flags & TDF_NO_DEFAULT_RADIO_BUTTON == 0 {
        let pick = if td.page.radios.iter().any(|r| r.0 == td.page.default_radio) { td.page.default_radio } else { td.page.radios[0].0 };
        send(item(dlg, pick), BM_SETCHECK, 1, 0);
        td.radio = pick;
    }
    if td.page.flags & TDF_VERIFICATION_FLAG_CHECKED != 0 {
        send(item(dlg, ID_VERIFY), BM_SETCHECK, 1, 0);
    }
    if td.page.flags & TDF_EXPANDED_BY_DEFAULT == 0 {
        set_expanded(dlg, td, false);
    }
    let focus = item(dlg, td.default_id);
    if focus != 0 {
        unsafe { crate::SetFocus(focus) };
    }
    if td.page.flags & TDF_CALLBACK_TIMER != 0 {
        td.started = unsafe { crate::GetTickCount() };
        unsafe { crate::SetTimer(dlg, TIMER_ID, 200, 0) };
    }
    notify(dlg, td, TDN_DIALOG_CONSTRUCTED, 0, 0);
    notify(dlg, td, if td.navigated { TDN_NAVIGATED } else { TDN_CREATED }, 0, 0);
}

/// A button was clicked (or Escape, Enter, TDM_CLICK_BUTTON): end the
/// dialog unless the callback keeps it open.
fn click(dlg: Hwnd, td: &mut Td, id: i32) {
    if notify(dlg, td, TDN_BUTTON_CLICKED, id as u64, 0) != S_OK {
        return;
    }
    td.verified = send(item(dlg, ID_VERIFY), BM_GETCHECK, 0, 0) == 1;
    if let Some(r) = td.page.radios.iter().find(|r| send(item(dlg, r.0), BM_GETCHECK, 0, 0) == 1) {
        td.radio = r.0;
    }
    unsafe { crate::EndDialog(dlg, id as i64) };
}

fn command(dlg: Hwnd, td: &mut Td, id: i32, code: u32) -> bool {
    if code != 0 {
        return false; // only BN_CLICKED
    }
    if id == ID_EXPANDO {
        let on = !td.expanded;
        set_expanded(dlg, td, on);
        notify(dlg, td, TDN_EXPANDO_BUTTON_CLICKED, on as u64, 0);
    } else if id == ID_VERIFY {
        let on = send(item(dlg, ID_VERIFY), BM_GETCHECK, 0, 0) == 1;
        notify(dlg, td, TDN_VERIFICATION_CLICKED, on as u64, 0);
    } else if td.page.radios.iter().any(|r| r.0 == id) {
        td.radio = id;
        notify(dlg, td, TDN_RADIO_BUTTON_CLICKED, id as u64, 0);
    } else if td.push.contains(&id) || (id == IDCANCEL && td.cancel_ok) {
        click(dlg, td, id);
    } else if id != IDCANCEL {
        return false;
    }
    // Escape without a way to cancel does nothing.
    true
}

fn message(dlg: Hwnd, td: &mut Td, msg: u32, wp: u64, lp: i64) -> i64 {
    match msg {
        TDM_NAVIGATE_PAGE => {
            if let Some(page) = parse(lp as *const u8) {
                td.next = Some(page);
                unsafe { crate::EndDialog(dlg, 0) };
            }
            0
        }
        TDM_CLICK_BUTTON => {
            command(dlg, td, wp as i32, 0);
            0
        }
        TDM_SET_MARQUEE_PROGRESS_BAR => {
            let bar = item(dlg, ID_PROGRESS);
            let st = unsafe { crate::GetWindowLongPtrW(bar, GWL_STYLE) } as u32;
            let st = if wp != 0 { st | PBS_MARQUEE } else { st & !PBS_MARQUEE };
            unsafe { crate::SetWindowLongPtrW(bar, GWL_STYLE, st as i64) };
            1
        }
        TDM_SET_PROGRESS_BAR_STATE => send(item(dlg, ID_PROGRESS), PBM_SETSTATE, wp, 0),
        TDM_SET_PROGRESS_BAR_RANGE => send(item(dlg, ID_PROGRESS), PBM_SETRANGE, 0, lp),
        TDM_SET_PROGRESS_BAR_POS => send(item(dlg, ID_PROGRESS), PBM_SETPOS, wp, 0),
        TDM_SET_PROGRESS_BAR_MARQUEE => send(item(dlg, ID_PROGRESS), PBM_SETMARQUEE, wp, lp),
        TDM_SET_ELEMENT_TEXT => element_text(dlg, td, wp, lp, true),
        TDM_UPDATE_ELEMENT_TEXT => element_text(dlg, td, wp, lp, false),
        TDM_CLICK_RADIO_BUTTON => {
            let id = wp as i32;
            if td.page.radios.iter().any(|r| r.0 == id) {
                for r in &td.page.radios {
                    send(item(dlg, r.0), BM_SETCHECK, (r.0 == id) as u64, 0);
                }
                td.radio = id;
                notify(dlg, td, TDN_RADIO_BUTTON_CLICKED, id as u64, 0);
            }
            0
        }
        TDM_ENABLE_BUTTON | TDM_ENABLE_RADIO_BUTTON => {
            unsafe { crate::EnableWindow(item(dlg, wp as i32), (lp != 0) as Bool) };
            0
        }
        TDM_CLICK_VERIFICATION => {
            let check = item(dlg, ID_VERIFY);
            if check != 0 {
                send(check, BM_SETCHECK, (wp != 0) as u64, 0);
                if lp != 0 {
                    unsafe { crate::SetFocus(check) };
                }
                notify(dlg, td, TDN_VERIFICATION_CLICKED, (wp != 0) as u64, 0);
            }
            0
        }
        TDM_UPDATE_ICON => {
            // TDIE_ICON_MAIN; the footer shows no icon here.
            if wp == 0 {
                let h = icon(&td.page, lp as u64);
                let ctl = item(dlg, ID_ICON);
                if ctl != 0 && h != 0 {
                    td.icon = h;
                    send(ctl, STM_SETICON, h, 0);
                }
            }
            0
        }
        // TDM_SET_BUTTON_ELEVATION_REQUIRED_STATE: no shield on buttons here.
        _ => 0,
    }
}

unsafe extern "system" fn task_proc(dlg: Hwnd, msg: u32, wp: u64, lp: i64) -> i64 {
    if msg == WM_INITDIALOG {
        DIALOGS.lock().insert(dlg, lp as usize);
        init(dlg, unsafe { &mut *(lp as *mut Td) });
        return 0; // the focus is set
    }
    let Some(p) = DIALOGS.lock().get(&dlg).copied() else { return 0 };
    let td = unsafe { &mut *(p as *mut Td) };
    match msg {
        WM_COMMAND => command(dlg, td, (wp & 0xFFFF) as i32, ((wp >> 16) & 0xFFFF) as u32) as i64,
        WM_CTLCOLORSTATIC if lp as Hwnd == item(dlg, ID_MAIN) && lp != 0 => {
            // The main instruction, in its blue.
            unsafe {
                crate::SetTextColor(wp, 0x0099_3300);
                crate::SetBkMode(wp, 1);
                crate::GetSysColorBrush(15) as i64
            }
        }
        WM_TIMER if wp == TIMER_ID => {
            let now = unsafe { crate::GetTickCount() };
            if notify(dlg, td, TDN_TIMER, now.wrapping_sub(td.started) as u64, 0) != S_OK {
                td.started = now;
            }
            1
        }
        WM_HELP => {
            notify(dlg, td, TDN_HELP, 0, 0);
            1
        }
        WM_DESTROY => {
            if td.page.flags & TDF_CALLBACK_TIMER != 0 {
                unsafe { crate::KillTimer(dlg, TIMER_ID) };
            }
            notify(dlg, td, TDN_DESTROYED, 0, 0);
            DIALOGS.lock().remove(&dlg);
            0
        }
        TDM_NAVIGATE_PAGE..=TDM_UPDATE_ICON => {
            let r = message(dlg, td, msg, wp, lp);
            unsafe { crate::SetWindowLongPtrW(dlg, DWLP_MSGRESULT, r) };
            1
        }
        _ => 0,
    }
}

/// Run a task dialog page by page: (HRESULT, button, radio button, checked).
fn run(mut page: Page) -> (i32, i32, i32, bool) {
    let mut navigated = false;
    loop {
        let mut push: Vec<i32> = page.buttons.iter().map(|b| b.0).collect();
        push.extend(COMMON.iter().filter(|c| page.common & c.0 != 0).map(|c| c.1));
        if push.is_empty() {
            push.push(1);
        }
        let default_id = if page.default_button != 0 && push.contains(&page.default_button) { page.default_button } else { push[0] };
        let cancel_ok = page.flags & TDF_ALLOW_DIALOG_CANCELLATION != 0 || push.contains(&IDCANCEL);
        let has_details = !page.expanded.is_empty();
        let main_icon = icon(&page, page.main_icon);
        let mut td = Box::new(Td {
            page,
            push,
            default_id,
            cancel_ok,
            expanded: has_details,
            big_font: font(-16),
            icon: main_icon,
            started: 0,
            navigated,
            next: None,
            radio: 0,
            verified: false,
        });
        let t = template(&td);
        let r = unsafe {
            crate::DialogBoxIndirectParamW(td.page.inst, t.as_ptr(), td.page.parent, task_proc as *const () as usize, &mut *td as *mut Td as i64)
        };
        unsafe { crate::DeleteObject(td.big_font) };
        if let Some(next) = td.next.take() {
            page = next;
            navigated = true;
            continue;
        }
        if r == -1 {
            return (E_FAIL, 0, 0, false);
        }
        return (S_OK, r as i32, td.radio, td.verified);
    }
}

/// `TaskDialog(hwnd, inst, title, main, content, buttons, icon, *button)`.
#[no_mangle]
pub unsafe extern "system" fn TaskDialog(hwnd: Hwnd, inst: u64, title: *const u16, main: *const u16, content: *const u16, buttons: u32,
                                         icon: *const u16, out: *mut i32) -> i32 {
    let mut t = text(inst, title as u64);
    if t.is_empty() {
        t = exe_name();
    }
    let page = Page {
        parent: hwnd,
        inst,
        flags: 0,
        common: buttons,
        title: t,
        main: text(inst, main as u64),
        content: text(inst, content as u64),
        main_icon: icon as u64,
        buttons: Vec::new(),
        default_button: 0,
        radios: Vec::new(),
        default_radio: 0,
        verify: Vec::new(),
        expanded: Vec::new(),
        expand_label: Vec::new(),
        collapse_label: Vec::new(),
        footer: Vec::new(),
        callback: 0,
        refdata: 0,
        width: 0,
    };
    let (hr, button, _, _) = run(page);
    if !out.is_null() {
        unsafe { *out = button };
    }
    hr
}

/// `TaskDialogIndirect(config, *button, *radio, *verification)`.
#[no_mangle]
pub unsafe extern "system" fn TaskDialogIndirect(config: *const u8, out: *mut i32, radio: *mut i32, verify: *mut Bool) -> i32 {
    let Some(page) = parse(config) else { return E_INVALIDARG };
    let (hr, button, r, v) = run(page);
    unsafe {
        if !out.is_null() {
            *out = button;
        }
        if !radio.is_null() {
            *radio = r;
        }
        if !verify.is_null() {
            *verify = v as Bool;
        }
    }
    hr
}
