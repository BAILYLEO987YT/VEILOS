//! Opening a file: which app opens which kind of file, and "How do you want
//! to open this file?" (Open with).
//!
//! What opens a file, first found:
//! 1. A program (.exe, .com) runs; a shortcut opens what it's to
//!    (gui::shortcuts).
//! 2. The user's own choice for its extension ("Always" in the question),
//!    kept in their home folder (`/home/<user>/file_types.cfg`).
//! 3. A program registered for it in the registry, as Windows installers do
//!    (`HKCR\.ext` names a ProgID; its `shell\open\command` is run).
//! 4. VEILOS's own: an .msi package in Windows Installer, text in the Text Editor, pictures in the viewer, sound
//!    in Music, a PDF in the PDF viewer, a batch file in a
//!    Terminal (by /SYSTEM/cmd.exe, or /cmd.exe if the user has put one there).
//! 5. A file with no extension whose start reads as text: the Text Editor.
//! 6. Otherwise the user is asked, as Windows asks.
//!
//! The question lists VEILOS's apps that can open the file, the programs
//! registered for it, the ones chosen before, and those in `/` and
//! `/Program Files`, and takes a path to any other program. "Just once"
//! opens it; "Always" also makes that the choice for its extension.
//!
//! Everything here runs in the GUI task (desktop::poll_input and the key
//! dispatch).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;

use crate::fs::vfs::VFS;
use crate::gui::desktop::{notify, work_area, NotifCategory};
use crate::gui::look::{self, Kind};
use crate::gui::gui_toolkit::{Rect, Renderer, ACTIVE_THEME};
use crate::userland::apps::{self, NameEdit};

/// What a file is opened with.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Handler {
    /// The Text Editor.
    Editor,
    /// The picture viewer.
    Viewer,
    /// The music player.
    Music,
    /// The PDF viewer.
    Pdf,
    /// The zip window (userland::zip_viewer).
    Zip,
    /// Its first bytes, in hex, in a terminal window.
    Bytes,
    /// A Windows program at `exe` (a VEILOS path), with `args` on its
    /// command line: "%1" there is the file (a C:\ path).
    Program { exe: String, args: String },
}

/// The largest file the Text Editor opens: it holds the whole text, four
/// bytes a character (item 30 is a buffer that doesn't).
const TEXT_MAX: u64 = 8 << 20;
/// The largest picture the viewer opens: the file and its pixels are in
/// memory together.
const VIEW_MAX: u64 = 32 << 20;
/// How much of a file is read to tell whether it's text, and shown by Bytes.
const SNIFF: usize = 4096;
/// Windows Installer (win32/msi), which installs an .msi package.
const MSIEXEC: &str = "/system/msiexec.exe";
/// What the viewer decodes (MediaViewer::prepare and its paint).
const VIEWER_EXTS: &[&str] = &["BMP", "TGA", "PNG", "JPG", "JPEG", "GIF", "VMV"];

/// The extension, upper-cased ("" if none).
fn ext_of(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => name[i + 1..].to_ascii_uppercase(),
        _ => String::new(),
    }
}

/// A VEILOS path as Windows programs see it: "C:\dir\file".
fn dos_path(path: &str) -> String {
    format!("C:{}", path.replace('/', "\\"))
}

/// A Windows path ("C:\dir\file", or "\dir\file") as a VEILOS path, with
/// the environment variables a registered command uses expanded. None for
/// another drive.
fn vfs_path(dos: &str) -> Option<String> {
    let mut s = String::from(dos.trim().trim_matches('"'));
    for (var, value) in [("%SYSTEMROOT%", "C:\\system"), ("%WINDIR%", "C:\\system"), ("%PROGRAMFILES%", "C:\\Program Files")] {
        if let Some(i) = s.to_ascii_uppercase().find(var) {
            s.replace_range(i..i + var.len(), value);
        }
    }
    let rest = match s.as_bytes() {
        [d, b':', ..] if d.eq_ignore_ascii_case(&b'c') => &s[2..],
        [_, b':', ..] => return None,
        _ => &s[..],
    };
    let p = rest.replace('\\', "/");
    Some(if p.starts_with('/') { p } else { format!("/{}", p) })
}

fn is_file(path: &str) -> bool {
    VFS.stat(path).is_some_and(|s| !s.is_dir)
}

pub fn is_program(path: &str) -> bool {
    matches!(ext_of(path).as_str(), "EXE" | "COM") && is_file(path)
}

/// A program's name for the list: "notepad.exe" is "Notepad".
fn program_label(exe: &str) -> String {
    let name = exe.rsplit('/').next().unwrap_or(exe);
    let stem = name.rfind('.').map_or(name, |i| &name[..i]);
    let mut c = stem.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::from(name),
    }
}

/// A program, given the file as its one argument.
fn program(exe: &str) -> Handler {
    Handler::Program { exe: String::from(exe), args: String::from("\"%1\"") }
}

fn handler_label(h: &Handler) -> String {
    match h {
        Handler::Editor => String::from("Text Editor"),
        Handler::Viewer => String::from("Pictures"),
        Handler::Music => String::from("Music"),
        Handler::Pdf => String::from("PDF Viewer"),
        Handler::Zip => String::from("Zip archives"),
        Handler::Bytes => String::from("Bytes (hex view)"),
        Handler::Program { exe, .. } if exe.eq_ignore_ascii_case(MSIEXEC) => String::from("Windows Installer"),
        Handler::Program { exe, .. } => program_label(exe),
    }
}

// -----| VEILOS's own |-----

/// Has the owner put Windows' cmd.exe on the disk? Programs
/// get it, then, in place of the Terminal's (/SYSTEM/cmd.exe).
pub fn own_cmd() -> bool {
    is_file("/cmd.exe")
}

fn builtin(ext: &str) -> Option<Handler> {
    if VIEWER_EXTS.contains(&ext) {
        return Some(Handler::Viewer);
    }
    if crate::userland::music_player::EXTS.contains(&ext) {
        return Some(Handler::Music);
    }
    match ext {
        "PDF" => Some(Handler::Pdf),
        "ZIP" => Some(Handler::Zip),
        // As Explorer runs them: cmd /c, in a console window.
        "BAT" | "CMD" if own_cmd() || is_file("/SYSTEM/cmd.exe") => {
            let exe = if own_cmd() { "/cmd.exe" } else { "/SYSTEM/cmd.exe" };
            Some(Handler::Program { exe: String::from(exe), args: String::from("/c \"%1\"") })
        }
        "BAT" | "CMD" | "VSH" | "SH" | "PS1" => Some(Handler::Editor),
        "MSI" if is_file(MSIEXEC) => Some(Handler::Program { exe: String::from(MSIEXEC), args: String::from("/i \"%1\"") }),
        _ if crate::gui::file_icons::kind_of(&format!("x.{}", ext), false) == crate::gui::file_icons::Kind::Text => {
            Some(Handler::Editor)
        }
        _ => None,
    }
}

/// Does the file start like text, in an encoding the Text Editor reads
/// (UTF-8, UTF-16 or ANSI: text_encoding)? An empty file is text.
fn looks_like_text(path: &str) -> bool {
    let Ok(f) = VFS.open(path) else { return false };
    let mut buf = alloc::vec![0u8; SNIFF];
    let Ok(n) = f.read_at(0, &mut buf) else { return false };
    // Only the start: a character may be cut off where it ends.
    crate::userland::text_encoding::decode_part(&buf[..n], n == SNIFF).is_some()
}

/// Does the file start as a zip does?
fn starts_as_zip(path: &str) -> bool {
    let mut b = [0u8; 4];
    VFS.open(path).is_ok_and(|f| f.read_at(0, &mut b) == Ok(4)) && (b == *b"PK\x03\x04" || b == *b"PK\x05\x06")
}

// -----| The registry |-----

const CLASSES: &str = r"HKLM\SOFTWARE\Classes";

/// A string value (REG_SZ or REG_EXPAND_SZ).
fn reg_str(key: &str, name: &str) -> Option<String> {
    let (kind, data) = crate::nt::registry::kernel_get(key, name)?;
    if kind != 1 && kind != 2 {
        return None;
    }
    let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
    Some(String::from_utf16_lossy(&units))
}

/// A `shell\open\command`: the program (it must be there) and its
/// arguments. With no "%1" the file goes after them, as Windows passes it.
fn parse_command(cmd: &str) -> Option<Handler> {
    let cmd = cmd.trim();
    let (exe, rest) = if let Some(quoted) = cmd.strip_prefix('"') {
        let end = quoted.find('"')?;
        (&quoted[..end], &quoted[end + 1..])
    } else {
        cmd.split_at(cmd.find(char::is_whitespace).unwrap_or(cmd.len()))
    };
    let exe = vfs_path(exe)?;
    if !is_program(&exe) {
        return None;
    }
    let mut args = String::from(rest.trim()).replace("%L", "%1").replace("%l", "%1");
    if !args.contains("%1") {
        if !args.is_empty() {
            args.push(' ');
        }
        args.push_str("\"%1\"");
    }
    Some(Handler::Program { exe, args })
}

/// The programs registered for `.ext`: its ProgID's first, then those under
/// OpenWithProgids; each one whose command names a program that's there.
fn registered(ext: &str) -> Vec<Handler> {
    if ext.is_empty() {
        return Vec::new();
    }
    let key = format!(r"{}\.{}", CLASSES, ext.to_ascii_lowercase());
    let mut progids: Vec<String> = reg_str(&key, "").into_iter().filter(|p| !p.is_empty()).collect();
    if let Some(values) = crate::nt::registry::kernel_values(&format!(r"{}\OpenWithProgids", key)) {
        progids.extend(values.into_iter().map(|(name, _, _)| name).filter(|n| !n.is_empty()));
    }
    let mut out: Vec<Handler> = Vec::new();
    for id in progids {
        let Some(cmd) = reg_str(&format!(r"{}\{}\shell\open\command", CLASSES, id), "") else { continue };
        if let Some(h) = parse_command(&cmd) {
            if !out.contains(&h) {
                out.push(h);
            }
        }
    }
    out
}

// -----| The user's choices |-----

/// The signed-in user's choices: (user, [(extension, handler)]).
static CHOICES: Mutex<Option<(String, Vec<(String, Handler)>)>> = Mutex::new(None);

fn user() -> String {
    crate::security::users::SESSION.lock().username.clone()
}

fn choices_file(user: &str) -> String {
    format!("/home/{}/file_types.cfg", user)
}

/// A line of the file: "TXT=editor", "LOG=program\t/notepad.exe\t"%1"".
fn parse_line(line: &str) -> Option<(String, Handler)> {
    let (ext, h) = line.split_once('=')?;
    let ext = ext.trim().trim_start_matches('.').to_ascii_uppercase();
    if ext.is_empty() {
        return None;
    }
    let h = match h.trim_end() {
        "editor" => Handler::Editor,
        "viewer" => Handler::Viewer,
        "music" => Handler::Music,
        "pdf" => Handler::Pdf,
        "zip" => Handler::Zip,
        "bytes" => Handler::Bytes,
        p => {
            let mut parts = p.splitn(3, '\t');
            if parts.next()? != "program" {
                return None;
            }
            let exe = String::from(parts.next()?);
            let args = String::from(parts.next().unwrap_or("\"%1\""));
            Handler::Program { exe, args }
        }
    };
    Some((ext, h))
}

fn format_line(ext: &str, h: &Handler) -> String {
    match h {
        Handler::Editor => format!("{}=editor", ext),
        Handler::Viewer => format!("{}=viewer", ext),
        Handler::Music => format!("{}=music", ext),
        Handler::Pdf => format!("{}=pdf", ext),
        Handler::Zip => format!("{}=zip", ext),
        Handler::Bytes => format!("{}=bytes", ext),
        Handler::Program { exe, args } => format!("{}=program\t{}\t{}", ext, exe, args),
    }
}

/// Run `f` on the signed-in user's choices, read from their file the first
/// time (and again after someone else signs in).
fn with_choices<R>(f: impl FnOnce(&str, &mut Vec<(String, Handler)>) -> R) -> R {
    let me = user();
    let mut g = CHOICES.lock();
    if g.as_ref().is_none_or(|(u, _)| *u != me) {
        let list = if me.is_empty() {
            Vec::new()
        } else {
            VFS.read_file(&choices_file(&me))
                .ok()
                .and_then(|b| String::from_utf8(b).ok())
                .map(|t| t.lines().filter(|l| !l.starts_with('#')).filter_map(parse_line).collect())
                .unwrap_or_default()
        };
        *g = Some((me, list));
    }
    let (u, list) = g.as_mut().unwrap();
    f(u, list)
}

fn user_choice(ext: &str) -> Option<Handler> {
    with_choices(|_, list| list.iter().find(|(e, _)| e == ext).map(|(_, h)| h.clone()))
}

/// "Always": `h` opens `.ext` files from now on, for this user.
fn set_choice(ext: &str, h: &Handler) {
    let saved = with_choices(|me, list| {
        list.retain(|(e, _)| e != ext);
        list.push((String::from(ext), h.clone()));
        if me.is_empty() {
            return None;
        }
        let mut text = String::from("# What opens each kind of file: Open with, then Always.\n");
        for (e, h) in list.iter() {
            text.push_str(&format_line(e, h));
            text.push('\n');
        }
        let path = choices_file(me);
        let fresh = VFS.stat(&path).is_none();
        Some((VFS.write_file(&path, text.as_bytes()).is_ok(), fresh, path))
    });
    match saved {
        Some((true, fresh, path)) => {
            if fresh {
                crate::security::access::note_created(crate::security::access::session_uid(), &path);
            }
        }
        Some((false, _, path)) => {
            notify(NotifCategory::Warning, "Open with", &format!("The choice couldn't be saved in {}", path));
        }
        None => {}
    }
}

/// Settings' Default apps: the user's choices, (extension, what opens it).
pub fn choices() -> Vec<(String, String)> {
    let mut list: Vec<(String, String)> = with_choices(|_, list| {
        list.iter().map(|(e, h)| (e.clone(), handler_label(h))).collect()
    });
    list.sort();
    list
}

/// Forget the user's choice for `.ext`: VEILOS's own (or a registered
/// program, or the question) opens it again. False if there was none, or
/// it couldn't be kept.
pub fn forget_choice(ext: &str) -> bool {
    let ext = ext.trim_start_matches('.').to_ascii_uppercase();
    let saved = with_choices(|me, list| {
        let before = list.len();
        list.retain(|(e, _)| *e != ext);
        if list.len() == before || me.is_empty() {
            return None;
        }
        let mut text = String::from("# What opens each kind of file: Open with, then Always.\n");
        for (e, h) in list.iter() {
            text.push_str(&format_line(e, h));
            text.push('\n');
        }
        Some(VFS.write_file(&choices_file(me), text.as_bytes()).is_ok())
    });
    match saved {
        Some(true) => true,
        Some(false) => {
            notify(NotifCategory::Warning, "Default apps", "The change couldn't be saved");
            false
        }
        None => false,
    }
}

/// What opens `.ext` with no choice of the user's: a registered program,
/// or VEILOS's own; None: the question.
pub fn default_for(ext: &str) -> Option<String> {
    let ext = ext.trim_start_matches('.').to_ascii_uppercase();
    registered(&ext).into_iter().next().or_else(|| builtin(&ext)).map(|h| handler_label(&h))
}

/// The programs chosen before, for any extension.
fn chosen_programs() -> Vec<Handler> {
    with_choices(|_, list| {
        list.iter().filter(|(_, h)| matches!(h, Handler::Program { .. })).map(|(_, h)| h.clone()).collect()
    })
}

// -----| Opening |-----

/// What opens `name` (at `path`) without asking, if anything does.
fn handler_for(path: &str, name: &str) -> Option<Handler> {
    let ext = ext_of(name);
    if !ext.is_empty() {
        // Not a program that has gone since (Notepad came with older
        // versions): what would open it without the choice does then.
        let gone = |h: &Handler| matches!(h, Handler::Program { exe, .. } if !is_program(exe));
        if let Some(h) = user_choice(&ext).filter(|h| !gone(h)) {
            return Some(h);
        }
        if let Some(h) = registered(&ext).into_iter().next() {
            return Some(h);
        }
        return builtin(&ext);
    }
    looks_like_text(path).then_some(Handler::Editor)
}

/// Open the file at `path` (named `name`; not a folder): a program runs,
/// anything else opens in what opens its kind, or the user is asked.
pub fn open(path: &str, name: &str) {
    // A native package: checked, then the install dialog asks.
    if ext_of(name).eq_ignore_ascii_case(veil_abi::package::EXTENSION) {
        crate::gui::install_dialog::open(path);
        return;
    }
    if crate::gui::shortcuts::is_shortcut(name) {
        crate::gui::shortcuts::open(path, None);
        return;
    }
    if is_program(path) {
        apps::run_program(path, "", name);
        return;
    }
    match handler_for(path, name) {
        Some(h) => open_as(path, name, &h),
        None => ask(path, name, false),
    }
}

/// A program's "Open in Security Mode" (on a system in Performance Mode) or
/// "Open in Performance Mode" (in Security Mode): None for anything else.
pub fn mode_item(path: &str) -> Option<crate::gui::desktop::ContextMenuItem> {
    use crate::security::policy::{self, PolicyMode};
    if !is_program(path) && crate::gui::shortcuts::program_of(path).is_none() {
        return None;
    }
    let mode = match policy::system() {
        PolicyMode::Performance => PolicyMode::Security,
        PolicyMode::Security => PolicyMode::Performance,
    };
    Some(crate::gui::desktop::ContextMenuItem {
        label: alloc::format!("Open in {} Mode", policy::mode_name(mode)),
        action: crate::gui::desktop::ContextAction::OpenInMode(String::from(path), mode),
        enabled: true,
    })
}

/// Run the program at `path` held in `mode` (its menu's Open in ... Mode).
pub fn open_in_mode(path: &str, mode: crate::security::policy::PolicyMode) {
    if !crate::security::access::user_may(path, crate::security::access::Op::Read) {
        return;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    crate::userland::apps::FREQUENT_FILES.lock().record(path);
    if crate::gui::shortcuts::is_shortcut(name) {
        crate::gui::shortcuts::open(path, Some(mode));
        return;
    }
    apps::run_program_in(path, "", name, Some(mode));
}

/// A file was chosen with Open in Text Editor window `editor`: it opens there
/// if nothing is in it, else in another.
pub fn text_chosen(editor: u32, answer: crate::userland::file_picker::Answer) {
    if let crate::userland::file_picker::Answer::File(path) = answer {
        let blank = apps::text_editor_slot_for_window(editor).filter(|&i| apps::TEXT_EDITOR_POOL[i].lock().is_blank());
        open_text(&path, blank);
    }
}

/// Open `path` in the Text Editor: the one in slot `blank`, or a new one.
fn open_text(path: &str, blank: Option<usize>) {
    let name = path.rsplit('/').next().unwrap_or(path);
    let size = VFS.stat(path).map_or(0, |s| s.size);
    if size > TEXT_MAX {
        return too_big(name, "the Text Editor", size, TEXT_MAX);
    }
    let Ok(data) = VFS.read_file(path) else { return unreadable(name) };
    // In its encoding, which saving keeps (text_encoding).
    let Some((text, encoding)) = crate::userland::text_encoding::decode(&data) else {
        notify(
            NotifCategory::Warning,
            "Open",
            &format!("{} isn't text, so the Text Editor can't open it. Open with... can choose another program", name),
        );
        return;
    };
    let Some(idx) = blank.or_else(|| apps::open_text_editor(100, 80, 560, 400, 0, path).map(|w| w.1)) else { return };
    let mut editor = apps::TEXT_EDITOR_POOL[idx].lock();
    // At the top, with the view.
    editor.path = String::from(path);
    editor.set_text(&text);
    editor.encoding = encoding;
}

fn too_big(name: &str, app: &str, size: u64, max: u64) {
    notify(
        NotifCategory::Warning,
        "Open",
        &format!("{} is too large for {} ({}; it opens files up to {})", name, app, apps::human_size(size), apps::human_size(max)),
    );
}

fn unreadable(name: &str) {
    notify(NotifCategory::Warning, "Couldn't open", &format!("Cannot read: {}", name));
}

/// Open the file at `path` with `h`.
pub fn open_as(path: &str, name: &str, h: &Handler) {
    let size = VFS.stat(path).map_or(0, |s| s.size);
    match h {
        Handler::Editor => open_text(path, None),
        Handler::Viewer => {
            if size > VIEW_MAX {
                return too_big(name, "Pictures", size, VIEW_MAX);
            }
            let Ok(data) = VFS.read_file(path) else { return unreadable(name) };
            apps::open_media_viewer(path, data);
        }
        Handler::Music => crate::userland::music_player::open(Some(path)),
        Handler::Pdf => crate::userland::pdf_viewer::open(path),
        Handler::Zip => crate::userland::zip_viewer::open(path),
        Handler::Bytes => {
            if !show_bytes(path, size) {
                return unreadable(name);
            }
        }
        Handler::Program { exe, args } => {
            let line = args.replace("%1", &dos_path(path));
            apps::run_program(exe, &line, &format!("{} in {}", name, program_label(exe)));
            return;
        }
    }
}

/// The first SNIFF bytes of the file in a terminal window, in hex and as
/// characters: 16 to a line, or 8 or 4 when the window is too narrow for
/// that (a tiled one). Only that much is read.
fn show_bytes(path: &str, size: u64) -> bool {
    let Ok(f) = VFS.open(path) else { return false };
    let mut buf = alloc::vec![0u8; SNIFF];
    let Ok(n) = f.read_at(0, &mut buf) else { return false };
    let Some((_id, idx)) = apps::open_terminal(100, 80, 640, 420, 0) else { return true };
    let mut term = apps::TERMINAL_POOL[idx].lock();
    // A line: the offset (8), two spaces, "XX " a byte, a space, a
    // character a byte.
    let (cols, _) = term.grid_size();
    let per_line = [16usize, 8, 4].into_iter().find(|&k| 11 + 4 * k <= cols).unwrap_or(4);
    term.history.clear();
    term.history.push(format!("=== {} ===", path));
    term.history.push(if (n as u64) < size {
        format!("{} bytes; the first {} shown", size, n)
    } else {
        format!("{} bytes", size)
    });
    term.history.push(String::new());
    for (i, chunk) in buf[..n].chunks(per_line).enumerate() {
        let mut line = format!("{:08X}  ", i * per_line);
        for k in 0..per_line {
            match chunk.get(k) {
                Some(b) => line.push_str(&format!("{:02X} ", b)),
                None => line.push_str("   "),
            }
        }
        line.push(' ');
        line.extend(chunk.iter().map(|&b| if (0x20..0x7F).contains(&b) { b as char } else { '.' }));
        term.history.push(line);
    }
    // From the top: what the file is, then its first bytes.
    term.scroll_anchor = Some(0);
    true
}

// -----| The question |-----

const ROW_H: i32 = 28;
const ROWS_SHOWN: usize = 7;

struct Ask {
    path: String,
    name: String,
    ext: String,
    /// What opens it now (Open with, from a menu).
    current: Option<Handler>,
    /// The apps listed; `pick` == choices.len() is the program path box.
    choices: Vec<Handler>,
    pick: usize,
    /// The first row shown.
    top: usize,
    other: NameEdit,
    /// The row last clicked, and when (a second click opens it).
    last_click: Option<(usize, u64)>,
}

static ASK: Mutex<Option<Ask>> = Mutex::new(None);

/// The question is open (it has the mouse and keyboard).
pub fn is_open() -> bool {
    ASK.lock().is_some()
}

/// Close it, choosing nothing (signing out).
pub fn close() {
    *ASK.lock() = None;
}

/// Can Open with choose what opens the file at `path`: a file, not a
/// program (a program runs itself), nor a shortcut (it opens what it's to).
pub fn can_choose(path: &str) -> bool {
    is_file(path) && !is_program(path) && !crate::gui::shortcuts::is_shortcut(path)
}

/// Open with, from a menu: choose what opens the file at `path`.
pub fn open_with(path: &str, name: &str) {
    if !can_choose(path) || !crate::security::access::user_may(path, crate::security::access::Op::Read) {
        return;
    }
    ask(path, name, true);
}

/// Ask what opens `name`: `chosen` from a menu (Open with), otherwise
/// because nothing does.
fn ask(path: &str, name: &str, chosen: bool) {
    let ext = ext_of(name);
    let current = if chosen { handler_for(path, name) } else { None };
    let mut choices: Vec<Handler> = Vec::new();
    let mut add = |h: Handler| {
        let dup = choices.iter().any(|c| match (c, &h) {
            (Handler::Program { exe: a, .. }, Handler::Program { exe: b, .. }) => a.eq_ignore_ascii_case(b),
            (a, b) => a == b,
        });
        if !dup {
            choices.push(h);
        }
    };
    if let Some(h) = current.clone() {
        add(h);
    }
    add(Handler::Editor);
    if VIEWER_EXTS.contains(&ext.as_str()) {
        add(Handler::Viewer);
    }
    if crate::userland::music_player::EXTS.contains(&ext.as_str()) {
        add(Handler::Music);
    }
    if ext == "PDF" {
        add(Handler::Pdf);
    }
    // Many kinds of file are zips (.jar, .docx, .apk).
    if starts_as_zip(path) {
        add(Handler::Zip);
    }
    for h in registered(&ext) {
        add(h);
    }
    for h in chosen_programs() {
        add(h);
    }
    for exe in programs_on_disk() {
        add(program(&exe));
    }
    add(Handler::Bytes);
    // The first: what opens it now; or the Text Editor for what reads as
    // text, otherwise Bytes.
    let pick = if current.is_some() {
        0
    } else if looks_like_text(path) {
        choices.iter().position(|h| *h == Handler::Editor).unwrap_or(0)
    } else {
        choices.iter().position(|h| *h == Handler::Bytes).unwrap_or(0)
    };
    let top = pick.saturating_sub(ROWS_SHOWN - 1);
    let mut other = NameEdit::for_path("");
    other.select_all();
    *ASK.lock() = Some(Ask {
        path: String::from(path),
        name: String::from(name),
        ext,
        current,
        choices,
        pick,
        top,
        other,
        last_click: None,
    });
}

/// The programs in `/` and one folder down in `/Program Files`.
fn programs_on_disk() -> Vec<String> {
    let mut out = Vec::new();
    let mut look = |dir: &str| {
        if let Ok(list) = VFS.list_dir(dir) {
            let mut names: Vec<String> = list
                .into_iter()
                .filter(|e| e.file_type != crate::fs::vfs::FileType::Directory)
                .map(|e| e.name)
                .filter(|n| matches!(ext_of(n).as_str(), "EXE" | "COM"))
                .collect();
            names.sort_by_key(|n| n.to_ascii_lowercase());
            out.extend(names.into_iter().map(|n| apps::join_in(dir, &n)));
        }
    };
    look("/");
    if let Ok(list) = VFS.list_dir("/Program Files") {
        for e in list {
            if e.file_type == crate::fs::vfs::FileType::Directory && e.name != "." && e.name != ".." {
                look(&format!("/Program Files/{}", e.name));
            }
        }
    }
    out
}

/// Where the question is, and its parts: the panel, the rows' area, the
/// program path box, and the buttons Always, Just once, Cancel.
struct Layout {
    panel: Rect,
    rows: Rect,
    field: Rect,
    always: Rect,
    once: Rect,
    cancel: Rect,
}

fn layout(shown: usize) -> Layout {
    // On the main display.
    let (mx, sw, _) = crate::gui::desktop::main_display();
    let sw = sw as i32;
    let (top, bottom) = work_area();
    let w = (sw - 24).clamp(260, 460);
    let h = (64 + shown as i32 * ROW_H + 12 + 20 + 28 + 14 + 40).min(bottom - top - 8);
    let panel = Rect::new(mx + (sw - w) / 2, top + ((bottom - top - h) / 2).max(4), w as u32, h as u32);
    let rows = Rect::new(panel.x + 12, panel.y + 64, (w - 24) as u32, (shown as i32 * ROW_H) as u32);
    let field_y = rows.y + rows.h as i32 + 12 + 20;
    let field = Rect::new(panel.x + 16, field_y, (w - 32) as u32, 28);
    let button = |from_right: i32| apps::panel_button(panel, from_right);
    Layout { panel, rows, field, always: button(2), once: button(1), cancel: button(0) }
}

impl Ask {
    fn shown(&self) -> usize {
        self.choices.len().min(ROWS_SHOWN)
    }

    fn layout(&self) -> Layout {
        layout(self.shown())
    }

    fn in_box(&self) -> bool {
        self.pick == self.choices.len()
    }

    /// Show the picked row.
    fn scroll_to_pick(&mut self) {
        if self.in_box() {
            return;
        }
        let shown = self.shown();
        if self.pick < self.top {
            self.top = self.pick;
        } else if self.pick >= self.top + shown {
            self.top = self.pick + 1 - shown;
        }
    }

    /// What was picked: a row's app, or the program whose path is typed.
    fn picked(&self) -> Result<Handler, String> {
        if !self.in_box() {
            return Ok(self.choices[self.pick].clone());
        }
        let typed = self.other.text();
        let typed = typed.trim();
        if typed.is_empty() {
            return Err(String::from("Type the path of a program (.exe), or pick one from the list"));
        }
        match vfs_path(typed) {
            Some(p) if is_program(&p) => Ok(program(&p)),
            _ => Err(format!("{} isn't a program (.exe) on this computer", typed)),
        }
    }
}

/// The question, drawn above the windows (desktop::paint_desktop).
pub fn paint() {
    let g = ASK.lock();
    let Some(a) = g.as_ref() else { return };
    let r = Renderer::new(0);
    let p = ACTIVE_THEME.lock().palette;
    let l = a.layout();
    let inner = l.panel.w as i32 - 32;
    look::panel(l.panel, &p);
    look::title(&format!("How do you want to open {}?", a.name), l.panel.x + 16, l.panel.y + 16, inner, &p);
    let sub = if a.current.is_some() {
        String::from("Choose what opens it")
    } else if a.ext.is_empty() {
        String::from("Nothing opens files like this yet")
    } else {
        format!("Nothing opens .{} files yet", a.ext.to_ascii_lowercase())
    };
    r.draw_text(&r.fit_text(&sub, inner), l.panel.x + 16, l.panel.y + 38, p.text_secondary);

    // The list.
    for (k, h) in a.choices.iter().enumerate().skip(a.top).take(a.shown()) {
        let y = l.rows.y + (k - a.top) as i32 * ROW_H;
        let row = Rect::new(l.rows.x, y, l.rows.w, ROW_H as u32 - 2);
        let ink = if k == a.pick { look::chosen(row, &p) } else { p.text_primary };
        let label = handler_label(h);
        r.draw_text(&label, row.x + 8, y + 7, ink);
        let detail = match h {
            _ if a.current.as_ref() == Some(h) => String::from("opens it now"),
            Handler::Program { exe, .. } => dos_path(exe),
            Handler::Bytes => String::from("the first 4 KB"),
            _ => String::from("VEILOS"),
        };
        let x = row.x + 8 + r.text_width(&label) + 12;
        let room = row.x + row.w as i32 - 8 - x;
        if room > 24 {
            let d = r.fit_text(&detail, room);
            r.draw_text(&d, row.x + row.w as i32 - 8 - r.text_width(&d), y + 7, p.text_secondary);
        }
    }
    // More above or below: a bar on the right.
    if a.choices.len() > a.shown() {
        let n = a.choices.len() as i32;
        let h = l.rows.h as i32;
        let bar_h = (h * a.shown() as i32 / n).max(12);
        let bar_y = l.rows.y + (h - bar_h) * a.top as i32 / (n - a.shown() as i32).max(1);
        r.fill_rect(Rect::new(l.rows.x + l.rows.w as i32 + 2, bar_y, 3, bar_h as u32), p.border);
    }

    // Another program.
    r.draw_text("Another program (its path):", l.panel.x + 16, l.field.y - 18, p.text_secondary);
    if a.in_box() {
        apps::paint_edit_box(&r, &a.other, l.field, p);
    } else {
        look::field(l.field, false, &p);
        let t = a.other.text();
        let (t, c) = if t.is_empty() { (String::from("C:\\Program Files\\..."), p.text_secondary) } else { (t, p.text_primary) };
        r.draw_text(&r.fit_text(&t, l.field.w as i32 - 8), l.field.x + 4, l.field.y + 5, c);
    }

    // The buttons. "Always" needs an extension to remember it by.
    look::button(l.always, "Always", Kind::Plain.when(!a.ext.is_empty()), &p);
    look::button(l.once, "Just once", Kind::Main, &p);
    look::button(l.cancel, "Cancel", Kind::Plain, &p);
}

/// Open the file with what was picked; with `always`, remember it for the
/// extension. A typed path that isn't a program keeps the question, saying
/// why.
fn confirm(always: bool) {
    let done = {
        let mut g = ASK.lock();
        let Some(a) = g.as_mut() else { return };
        if always && a.ext.is_empty() {
            notify(NotifCategory::Info, "Open with", "Files with no extension can only be opened just once");
            return;
        }
        match a.picked() {
            Ok(h) => g.take().map(|a| (a, h)),
            Err(why) => {
                drop(g);
                notify(NotifCategory::Warning, "Open with", &why);
                return;
            }
        }
    };
    let Some((a, h)) = done else { return };
    if always {
        set_choice(&a.ext, &h);
    }
    open_as(&a.path, &a.name, &h);
}

/// A button pressed at (x, y) (`right`: the right one). True if the
/// question took it: it takes every press, and one outside it is Cancel.
pub fn pointer_press(x: i32, y: i32, right: bool) -> bool {
    let mut g = ASK.lock();
    let Some(a) = g.as_mut() else { return false };
    let l = a.layout();
    if !l.panel.contains(x, y) {
        *g = None;
        return true;
    }
    if right {
        return true;
    }
    if l.rows.contains(x, y) {
        let k = a.top + ((y - l.rows.y) / ROW_H) as usize;
        if k < a.choices.len() {
            let now = crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed);
            let again = a.last_click.is_some_and(|(row, at)| row == k && now.saturating_sub(at) < 500);
            a.pick = k;
            a.last_click = Some((k, now));
            if again {
                drop(g);
                confirm(false);
            }
        }
        return true;
    }
    if l.field.contains(x, y) {
        a.pick = a.choices.len();
        a.other.place_caret(l.field, x);
        return true;
    }
    let pressed = [(l.always, Some(true)), (l.once, Some(false)), (l.cancel, None)]
        .into_iter()
        .find(|(b, _)| b.contains(x, y))
        .map(|(_, what)| what);
    match pressed {
        Some(Some(always)) => {
            drop(g);
            confirm(always);
        }
        Some(None) => *g = None,
        None => {}
    }
    true
}

/// A typed key: Enter is Just once, Esc Cancel, Tab goes between the list
/// and the path box, and the rest is typed into the box when it has the
/// caret. True if the question is open (it takes every key).
pub fn on_key(ch: char) -> bool {
    let mut g = ASK.lock();
    let Some(a) = g.as_mut() else { return false };
    match ch {
        '\n' | '\r' => {
            drop(g);
            confirm(false);
        }
        '\x1b' => *g = None,
        '\t' => {
            a.pick = if a.in_box() { a.top.min(a.choices.len().saturating_sub(1)) } else { a.choices.len() };
        }
        c if a.in_box() => a.other.type_char(c),
        _ => {}
    }
    true
}

/// A key without a character: Up and Down go through the list (and into
/// the box after its end), the caret keys move in the box.
pub fn on_raw(key: pc_keyboard::KeyCode) -> bool {
    use pc_keyboard::KeyCode as K;
    let mut g = ASK.lock();
    let Some(a) = g.as_mut() else { return false };
    let n = a.choices.len();
    match key {
        K::ArrowUp => {
            a.pick = a.pick.saturating_sub(1).min(n.saturating_sub(1));
            a.scroll_to_pick();
        }
        K::ArrowDown => {
            a.pick = (a.pick + 1).min(n);
            a.scroll_to_pick();
        }
        K::PageUp => {
            a.pick = a.pick.min(n.saturating_sub(1)).saturating_sub(ROWS_SHOWN);
            a.scroll_to_pick();
        }
        K::PageDown => {
            a.pick = (a.pick + ROWS_SHOWN).min(n.saturating_sub(1));
            a.scroll_to_pick();
        }
        _ if a.in_box() => a.other.raw_key(key),
        _ => {}
    }
    true
}

/// Ctrl+C, X, V or A (`key`) while the question is open: the path box's
/// (a paste goes into it, on one line). True if the question is open.
pub fn clipboard_key(key: char) -> bool {
    use crate::gui::clipboard::CLIPBOARD;
    if !is_open() {
        return false;
    }
    // Not with ASK held: the clipboard has its own lock.
    let pasted = if key == 'v' { CLIPBOARD.lock().paste_text(0) } else { None };
    let mut g = ASK.lock();
    let Some(a) = g.as_mut() else { return true };
    match key {
        'v' => {
            if let Some(text) = pasted {
                a.pick = a.choices.len();
                a.other.insert_str(text.lines().next().unwrap_or(""));
            }
        }
        'a' if a.in_box() => a.other.select_all(),
        'c' | 'x' if a.in_box() => {
            let t = a.other.selected_text();
            if !t.is_empty() {
                if key == 'x' {
                    a.other.insert_str("");
                }
                drop(g);
                CLIPBOARD.lock().copy_text(t, 0, false);
            }
        }
        _ => {}
    }
    true
}
